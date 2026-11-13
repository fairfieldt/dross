# Validation record

Source: Fuchsia `650b15d5ea9cfe67faf22ea68cb40e8bc3293303`.
Compiler: `rustc 1.101.0-nightly (f9ceb4a4d 2026-10-31)`, dated toolchain
`nightly-2026-11-01`, with `-Znext-solver=no`. Incremental compilation is disabled
in the standalone dev/test profiles after a reproducible compiler fingerprint
verification panic following regeneration. The extraction now carries an Oscar connection-tracking resource policy patch;
see README.md and patches/0002-bound-conntrack.patch.

Run from `dross/netstack3`; this selects its toolchain/config and inherits Oscar's
freestanding static relocation/code-model flags. Python preparation is pinned to
the same source revision for all imported directories. A fresh preparation in
`/tmp/oscar-netstack3-clean-proof` also succeeded; the fetched source is replaced
from fresh staging directories and cannot retain removed files from an older pin.

## OIPL raw-IP links, 2026-11-07

The `codex/ip-link` branch retains the upstream pin and the existing socket,
timer, fragment and conntrack policies. OIPL is a driver transport under the
same native/ONET application interfaces. VM tests use QEMU TCG with one and four
CPUs; physical acceptance is recorded below. No modem result is claimed.

| Check | Evidence |
| --- | --- |
| OIPL codec | Two host sequencing/layout tests and 3,656 independent Python/Rust comparisons |
| Raw-IP engines | IPv4-only, IPv6-only and dual-stack TCP/UDP at MTUs 1280 and 1500, with typed output and no Ethernet/neighbor-resolution path |
| Stream integrity | Exact 100,003-byte payloads, partial writes/reads and ring wrap, dropped SYN/data recovery using deterministic clocks, half-close/EOF |
| Datagram integrity | Empty packets, peek/truncation, source/destination/interface metadata, connected filtering, bounded RX queues, exact maximum MTU payload and one byte over |
| Configuration/ingress | Missing families and invalid MTU rejected; malformed/fragmented IPv4/IPv6 dropped; explicitly configured scoped IPv6 link-local delivery |
| Engine lifecycle | Link-down fails external sockets, self-address delivery survives, new connections succeed after up; unaccepted external children retire while listeners survive |
| Native service | Two real netd instances over bounded OIPL channels, TCP/UDP, A/AAAA DNS, CNAME/correlation/negative/cancel/timeout and UDP-to-TCP fallback |
| Pressure/lifetime | Full 256-message output channel, continued connect-timer and local-client dispatch, Link handling, stale RX drops, no queued TX replay; duplicate generation and peer closure retire workers |
| Bootstrap | Both/neither transport rejected, Packet-before-Info rejected, attached handles closed, no readiness on failure; down startup still serves loopback |
| Compatibility | Existing Ethernet engine and dual-stack native executables, native capability/Unix/OpenSSH suites on SMP 1 and 4; 267 framing, 1,534 TCP and 2,010 UDP/DNS independent codec comparisons |

Logs, commands and input hashes are in repository-root `results/ip-link/` and
`results/ip-link-20261107/` outside this branch. Regenerable binaries and ESPs
remain under `target/`. The native fixture supplies no PCI, DMA or Unix-service
authority to either netd. No performance improvement is claimed.

Build the VM inputs from this worktree:

```sh
# From dross/
cargo build --locked -p dross --target x86_64-unknown-none --release
cargo build --locked -p dross-boot --target x86_64-unknown-uefi --release
# From dross/netstack3/ (selects the pinned toolchain)
python3 prepare.py
cargo build --locked -p oscar-netd -p oscar-netstack3-engine --bins --target x86_64-unknown-none --release
python3 vm-test.py ip-link-test 1
python3 vm-test.py ip-link-test 4
python3 vm-test.py native-net-test 1
python3 vm-test.py native-net-test 4
python3 vm-test.py engine-test 1
python3 vm-test.py engine-test 4
python3 vm-test.py dual-stack-test 1
python3 vm-test.py dual-stack-test 4
# From dross/unix/
cargo test --locked -p oscar-ip-link
python3 ip-link/tests/check.py
python3 build.py
SMP=1 python3 test.py
SMP=4 python3 test.py
# From the repository root
python3 dross/protocol/tests/check.py
python3 dross/protocol/tests/check_network.py
python3 dross/protocol/tests/check_network_extensions.py
```

Two links in one engine (`two-link-test`) run the same way, and on AArch64 under
HVF or KVM with `--arch aarch64` (all four engine programs): build them with
`cargo build --locked -p oscar-netstack3-engine --bins --target aarch64-unknown-none --release`.
The service with two NICs runs on x86_64 with `python3 two-link-vm.py` and on
AArch64 with `python3 ../aarch64/test-virtio.py two-links wifi-only` after
`../aarch64/build.sh` and the native programs it packs (see that script).

ICMP echo sockets (`icmp-echo-test`) run the same way: an engine pings a peer
engine over Ethernet and itself over loopback, and checks the socket's identifier
on the wire, reply delivery to that socket only, truncation, the 16-reply queue
bound, refusals and close. The Linux side is in the Unix probe (`unix/probe`):
ping and raw ICMP sockets to 127.0.0.1, and BusyBox ping where `/usr/bin/ping` is
installed. `unix-probe --ping ADDRESS` runs the same checks against another host.

`vm-test.py` boots the selected finite native program as init and stops on its
success marker or a failure/timeout. For `native-net-test` it supplies the netd
and fixture executable images as boot modules; the fixture spawns its own peers
and bounded forwarding process. Full Unix tests bind SSH forwarding to the
host's tailnet address.

## IP-link hardware acceptance, 2026-11-07

The same implementation (`7864dc7d`) passed all four native test processes on
**enlight, Mac Pro 6,1 (24 logical CPUs)** and **Five, HiFive Unmatched A00
(four application harts)**: `ip-link-test`, `engine-test`, `dual-stack-test`,
and the two-netd OIPL `native-net-test`. Each process returned zero. Raw-IP
IPv4-only, IPv6-only and dual-stack TCP/UDP, MTU boundaries, deterministic loss,
link generations, bounded pressure, native DNS and Ethernet regressions passed.
These runs use deterministic packet queues and OIPL fixture channels on actual
Oscar hardware; they establish no modem, physical raw-IP driver or throughput
result. Mac Pro's physical Ethernet was used to collect the kernel log.

Evidence is in repository-root `results/ip-link-hardware-20261107/`:
`enlight-netlog.txt`, `five-1.log`, `acceptance.json`, image/module hashes,
boot/recovery logs and controller scripts. The Mac used lease 233 and a
one-shot EFI entry, then returned to Linux with its BootOrder unchanged; the
entry and temporary image were removed. Five used controller lease 23 and the
legacy board lock, RAM-only JTAG upload and fresh private DTB entropy. No
firmware or persistent board storage was written.

Five's first controller run timed out waiting for a terminal halt marker even
though all four test processes had already exited zero. Its embedded binary
bootstrap differs from init's named bootstrap, so the launcher had not obtained
a shutdown capability. After the user raised preserving reboot ability, no
shutdown request was added to the physical run. JTAG warm reset subsequently reached the stock U-Boot
prompt (`five-restore.log`), verifying powered reboot access. FTDI interfaces
were closed before releasing the lease. The reusable RV64 launcher now
explicitly closes its bootstrap capabilities and returns to the idle kernel
without requesting SBI shutdown; use the runner's `--live` mode to finish at
`ip-link-hardware: ALL PASSED`, then coordinate the powered warm-reset handoff.

Deck acceptance was **skipped at the user's request**. Two attempts produced
no captured networking result; the first image omitted the shell executable
needed for its SSH log collector. SteamOS return and original BootOrder were
verified, and the temporary EFI entry and USB image were removed before
controller lease 22 was released. No Deck pass is claimed.

Prepare the self-contained cohort from `dross/netstack3`:

```sh
python3 prepare.py
python3 hardware-test.py
python3 hardware-test.py --arch riscv64
```

The builder embeds stripped, hashed copies of the four tests and netd in a
finite launcher under `target/hardware-test/ARCH/`. Acquire the relevant gpuq
lease before hardware access and retain device locks. The RV64 launcher uses
the board's embedded binary bootstrap. The x86 launcher accepts init's named
bootstrap or the empty native-run bootstrap. Hardware staging remains a
separate operation; these build commands do not boot or modify a device.

## Address management and TCP buffers, 2026-11-06

`netd` keeps a DHCP lease and takes IPv6 addresses and routes from router
advertisements, on every platform. 17 host tests run the client against a fake server
(`cargo test --offline -p oscar-dhcp`). Under KVM, a third service in the normal Unix
image runs on a fake link against a fake server and router, and checks the source
address the stack then uses: renewal, rebinding, expiry, a change of address, NAK,
solicitation, SLAAC, the router's route and its withdrawal. `python3 unix/test.py`
passed with one and four CPUs, as did `dual-stack-test` and `engine-test`, with TCP
buffers of 128 KiB. Not tested against a real server: rebinding, expiry, NAK, conflict.
`results/rv64-net-20261106/x86/` has the logs.

## UDP, DNS and IPv6 integration, 2026-11-03

Native clients now use IPv4/IPv6 TCP and UDP plus separate bounded DNS query
capabilities. The private Linux adapter retains IPv4 TCP. There are no new kernel
syscalls or network-stack code in the kernel. IPv6 configuration was static at this
point, with derived link-local addresses, DAD, NDP and explicit scoped endpoints.

| Check | Result |
| --- | --- |
| Pinned native engine and service release builds | Pass |
| Native SDK tests under unchanged Oscar kernel | 91 native checks on one CPU, 96 on four; 28 POSIX checks in each cohort |
| Independent C/Rust UDP/DNS codecs | 2,010 comparisons passed |
| Existing TCP codecs and framing/bootstrap | 1,534 and 267 comparisons passed |
| Runtime host tests | 4 passed |
| DNS message parser | 6 host tests passed, including compression, hostile lengths, correlation, CNAME, TTL and bounded mutations |
| Upstream UDP/filter and preserved host proofs | 372, 676 and 5 tests passed |
| Native engine regression binaries | Legacy engine and new dual-stack suites passed |
| Native forwarding resolver regression | A/AAAA, foreign sender/ID/name rejection, retry, partial TCP fallback, CNAME absolute expiry, negative results, cancel, timeout and admission passed |
| Full Unix/native service/OpenSSH suite | Pass on one and four CPUs |

The native engine suite includes DAD success and detected duplicate addresses,
link restart, global/link-local NDP, IPv6 default gateway, TCP bytes/half-close,
UDP packet metadata/peek/truncation/empty datagrams/connected filtering/overflow,
`::1` and self-address delivery, scopes, minimum MTU, fragment rejection and a
single 32-socket admission budget across both families and UDP. Interface metadata
reports the core's destination-owning device, including self-address delivery.

The daemon fixture checks new UDP/IPv6/DNS protocols against the shared service
and against a second native-only daemon. The DNS server fixture runs over IPv4
and then IPv6 loopback, checking wrong source/ID/name rejection, same-packet and
follow-up CNAME lifetimes, UDP truncation/TCP fallback, cancellation, query expiry,
eight retained canceled queries, admission failure and reclamation after close.
TCP byte, ownership and observer-isolation regressions remain enabled.

The final native dual-stack and legacy engine binaries are SHA-256
`02e277f6db10f18e110185b773550014181c2ded16eef2acbd39a9ea1228508d`
and `d06e45cb110896128f721493253abfe3deb9e912e4cc61fce5285cf1b0c3cdec`.
The final service before staging strip is
`1262e0103d7805d878f9e629bd5ba0e513161e22c235022e4cddb1cf5a57cc58`;
the native fixture is
`f8522079d0ce1a835e803c99d546370f0fb62a211f57aa631881fc0a04bffb2e`.
QEMU logs, input manifests, host parser results and build commands are archived
under repository-root `results/dross/network-expanded-20261103/` outside this
branch. The native test image passed 96 OS checks and all three networking
regression executables. Hardware records are separate below.

The one-CPU SSH sample measured 0.80 MiB/s upload and 5.25 MiB/s download; four
CPUs measured 0.77 and 6.87 MiB/s. These TCG samples are functional observations,
not hardware throughput or a controlled before/after comparison.

The same frozen service passed a full physical run on enlight: 96 native checks,
the new native fixture, 49 Unix probes and all OpenSSH cases. The 8 MiB sample
measured 2.28 MiB/s upload and 10.79 MiB/s download. No GPU workload ran; GPU
clocks do not apply. Evidence is under
`results/dross/enlight-netstack3-dualstack-20261103/`.

A second physical boot tested against an independent Linux peer over the real
Broadcom NIC: TCP4/TCP6 exact 16,403-byte data with half-close/EOF, UDP4/UDP6 exact
1,007-byte and empty datagrams with source/interface checks, A/AAAA DNS over
IPv6 UDP, and truncated-UDP fallback to IPv6 TCP. The external fixture returned
zero and reported complete success. The peer bound only its existing tailnet
IPv4/IPv6 addresses; the test realm routed through that peer's physical on-link
gateways. No Linux interface, route or security setting was changed. Captured
peer requests confirm the physical data path separately from the local tests.

The full image SHA-256 is
`ab5c01af37fd31971be194bdf95986de18d455437b1d8caa8f2dc85587f2a6c1`.
The completed external image is
`4894a6a07eb3647b7aa75dbb5c35294119f3398fa60998e2455ea80cf5c88ab5`.
Both embed the same stripped daemon
`faaaa049157b900d065b7152a3876f90bd1286e5b55a367b0f177c5a82670f08`
and native fixture
`25d5f59ba63e7501a1c05efb22c191550655cf5dcb8384580dcb8cab8a5e0014`.
An earlier external boot lost final log lines after the native-only worker and
NIC logger exited. The repeat kept a supervisor-owned service anchor alive for
log flushing; the client grants and runtime binaries were unchanged. That
incomplete-capture attempt is retained separately and is not the final proof.

Both physical runs returned to normal Linux with the original BootOrder and
no pending BootNext. Temporary EFI entries/directories and uploads were removed,
the netlog receiver and independent peer were stopped and removed, and lease 205
was released. The peer's IPv4/IPv6 TCP/UDP ports were confirmed unbound.

The QEMU e1000 driver now accepts Ethernet multicast for NDP and DAD, matching
Broadcom Serve mode's existing multicast reception. The subsequent one-CPU full
service/OpenSSH run passed; its functional sample was 0.75/4.80 MiB/s. This is a
correctness setting, not an optional performance switch.

Resource limits remain explicit: 32 admitted sockets, UDP receive queues of
16 packets/32 KiB, eight retained DNS jobs, and 1,024 conntrack tuple entries per
family. Dual-stack mode can therefore retain 2,048 tuple entries. Neighbor state
and internal packet retention also have independent per-family bounds and can
still exhaust the finite worker heap. This is not a complete graceful-OOM or
per-client quota guarantee. IPv6 multicast application sockets, IP fragmentation,
DNSSEC validation and automatic service recovery are
outside this implementation.

## Initial IPv4/TCP service integration, 2026-11-03

The service replaces the smoltcp implementation. The binary remains named
`unix-netd` for existing boot configurations; it is built from package
`oscar-netd` in this workspace. The old crate and its dependency closure have
been removed from the Unix workspace. No kernel ABI changed.

| Check | Result |
| --- | --- |
| Complete `python3 dross/unix/build.py` | Pass, including the separate pinned-toolchain service build |
| Native engine under Oscar, four CPUs | Pass: learned ARP, lost SYN/data, bounded partial I/O, peek, half-close, EOF, 127/8 and self-address routes, admission, default gateway, link loss, fragments, pending cancellation and rejected shutdown |
| Connection tracking pressure | 1,500 SYN flows; 1,024 retained tuple entries, 988 limit hits, no binding-budget fault |
| Strict mixed self/normal tuple budget | Both IPv4/IPv6 regressions fail the old check at 1,025 entries and pass the new pre-insert check |
| Upstream filter unit suite after the policy patch | 676 passed |
| Preserved host proof tests | 5 passed |
| Native SDK and ownership tests | 84 native checks on one CPU, 89 on four; 28 POSIX checks in each cohort |
| Independent C/Rust network codecs | 1,534 comparisons passed |
| Existing framing/bootstrap codecs | 267 comparisons passed |
| Full Unix and OpenSSH suite | Pass on one and four CPUs |

The native daemon fixture runs against the same engine as Linux sockets, then
against a second daemon with no Linux factory or network registration. It checks
connect/listen grants, IPv6 Unsupported, readiness registration/rearm/cancel,
observer capability rejection without killing other clients, 96 KiB plus 17 bytes
of exact binary data, partial I/O, FIN/EOF, sending after peer FIN, accepted-stream
rights attenuation and abort. The second daemon exits after its fake Ethernet
endpoint closes.

The SSH tests authenticate with fixed test keys, upload and download 8 MiB with
hash checks, test ENOSPC, PTY input/resize, Ctrl-Z/foreground/Ctrl-C, rejected keys,
exit status and reconnect cleanup. QEMU uses TCG on macOS with an emulated e1000;
its host forwarding binds Pinkerton's tailnet address. The final one-CPU run
measured 0.81 MiB/s upload and 5.13 MiB/s download; four CPUs measured 0.79 and
7.13 MiB/s. These are emulation observations, not hardware results or a controlled
comparison with the previous stack. No GPU work ran; GPU clocks do not apply.

The final native engine test is SHA-256
`2d9d91658d4f1c5fc750c5705b3aee827c124d2d1f9070a9ee23a4dad82a34a9`,
7,904,008 bytes. The service is SHA-256
`e3fa634d67b7d1a63efd9e18cbfb98128f2fb2cac17eb9ee180453b7f176408b`,
3,817,608 bytes before staging strip. Logs, source hashes and artifact manifests
are archived at repository-root `results/dross/netstack3-service-20261103/`,
outside this branch. The engine cohort also exercises normal init's
`native-check` command and passes 89 native checks with zero failures.

Reproduce the service acceptance from the repository root:

```sh
python3 dross/unix/build.py
SMP=1 python3 dross/unix/test.py
SMP=4 python3 dross/unix/test.py
python3 dross/protocol/tests/check.py
python3 dross/protocol/tests/check_network.py
```

Physical acceptance also passed on enlight, a Mac Pro 6,1 with 24 logical CPUs.
The BCM57762 driver supplied real Ethernet frames over OETH. The same service
passed 89 native OS checks, the native TCP fixture including observer isolation,
and 49 Unix probes plus the full remote OpenSSH suite. The 8 MiB hash-checked transfer
measured 2.26 MiB/s upload and 10.69 MiB/s download. This is the new hardware
baseline; it is not a controlled before/after comparison. The hardware cohort did
not separately launch the complete 28-test POSIX program; that result applies
to the QEMU cohorts above.

The hardware image is SHA-256
`2b1cb96c47737d9d22cb0f2c97f7ecaf9ff6eb5a7e759e8d217a2ee1eb67b1bd`.
Its stripped `unix-netd` is 2,246,456 bytes, SHA-256
`36ecaee0f0c6f7636c8e5adedd8dc44ae105a05100dc47d33107dd38ed3b3023`.
Logs, exact input/source hashes, ELF checks and SSH transcripts are archived at
`results/dross/enlight-netstack3-service-20261103/`. The kernel is unchanged from
the earlier native proof. The finite boot reported all checks passed and requested
a clean reset. Linux returned with its original BootOrder, no BootNext and no
temporary EFI entry or directory. The capture helper was stopped and removed,
and the hardware lease was released.

These checks do not establish graceful recovery from every upstream allocation
failure, a complete per-client memory quota, automatic restart, IPv6/UDP service
support or DNS resolution. See README.md for the worker's resource boundaries.

## Earlier extraction proof

The following records the frozen proof before service integration. Its hashes
identify those archived artifacts; current builds also include the service and
resource-policy changes described above.

| Check | Result | Evidence |
| --- | --- | --- |
| Production core host compile | Pass | `target/core-check-final.log` |
| Production core `x86_64-unknown-none` compile | Pass | `target/freestanding-check.log` |
| Portable upstream unit suite | 3,278 passed; no failures or ignored tests | `target/upstream-tests.log` |
| Host proof tests | 5 passed | `target/proof-tests-final.log` |
| Host proof executable | Baseline, lost SYN and lost data pass | `target/proof-run.log` |
| Own native bindings and instantiated two-core runner, freestanding check | Pass | `target/native-check.log` |
| Native codegen/link and stripped ELF validation | Pass; ET_EXEC, x86-64 | `target/native-artifact.log` |
| Native worker under Oscar in QEMU | All three scenarios pass; child exit 0 | `target/qemu-pass/d47f1d6606ef9b3e381d61c04f55c04132598596d7b39b0c79596b54eb987381/qemu.log` |
| Native worker on enlight Mac Pro 6,1 | All three scenarios pass; child exit 0 | `results/dross/enlight-netstack3-20261103/acceptance.json` and `netlog.txt` (repository-root paths) |

The upstream suite selects base, core, datagram, device, filter, ICMP echo, IP,
TCP and UDP unit targets. It does not include Fuchsia services, driver/netemul
integration, Loom, fuzz campaigns or every upstream test target.

## Reproduction

```sh
python3 prepare.py
cargo check -p netstack3_core --locked
cargo check -p netstack3_core --target x86_64-unknown-none --locked
cargo test -p oscar-netstack3-proof --locked
cargo run -p oscar-netstack3-proof --locked
cargo test -p netstack3_core -p netstack3_base -p netstack3_tcp -p netstack3_ip -p netstack3_device -p netstack3_filter -p netstack3_datagram -p netstack3_udp -p netstack3_icmp_echo --lib --features testutils --locked
python3 notices.py
```

Install the target once if necessary:
`rustup target add x86_64-unknown-none --toolchain nightly-2026-11-01`.
Build the isolated native worker separately from the host harness:

```sh
python3 build-native.py
```

It produces `target/native-stage/oscar-netstack3-native` (7,546,296 file bytes,
ELF64 little-endian, ET_EXEC 2, machine 62, entry `0x927d50`), SHA-256
`d47f1d6606ef9b3e381d61c04f55c04132598596d7b39b0c79596b54eb987381`.
Its PT_LOAD memory-size fields sum to 7,549,130 bytes; that is a declared ELF
mapping size, not measured process memory. Native codegen requires the supported
`sha2_backend="soft"` configuration on this soft-float target. Compilation,
linking and stripping are verified. The corrected artifact passed native
execution under Oscar in QEMU and on the physical enlight Mac Pro 6,1.

The first native QEMU execution (artifact `61cc95a2…`) entered `main` and failed
because the production IPv6 state builder requires an explicit stable SLAAC
secret, even when this runner enables only IPv4. The runner now supplies a new
secret for each isolated endpoint through its native entropy-backed `RngContext`.
No assertion or core feature was disabled. The failed binary, checksum record,
runner source and QEMU log are preserved under
`target/failed-native/61cc95a20b5c92e4a50817ec29ccd73db4e018f159d78f9e3559b5bb0a57fdd6/`.
The root agent confirmed the replacement QEMU run: baseline, lost SYN and lost
data all passed, each reporting `ring_wraps: [1, 1, 1, 1]`. Lost data reported one
data retransmission. The final worker PASS line was followed by `native-run`
exit `Ok(0)`; the same boot passed 80 native OS tests and 28 POSIX tests.

The QEMU root filesystem contains exactly the corrected worker checksum above.
The cohort kernel SHA-256 was
`9d698dcda8595208c7c4b3f5fd8c06dd9a140975553ed145ef9080b2eaca69f5`,
and rootfs SHA-256 was
`261d49313e41245bc5b7a2dd93ad133fb7b35ac2ecae5a6a2f6c59216644f1b9`.
The saved command uses an IvyBridge CPU under TCG, 2 GiB RAM and `-net none`;
no hardware NIC or host TCP listener is used. Logs, command and cohort manifest
are preserved under the QEMU evidence directory in the table.

The root agent also confirmed the same worker, kernel, launcher and rootfs on
`enlight.tdf.sh`, a Mac Pro 6,1 with 24 logical CPUs. Physical reports matched the
QEMU reports below, including all four ring wraps, final PASS and child exit
`Ok(0)`. The physical boot also passed 80 native OS tests; its configuration did
not run the 28-test POSIX suite, so the POSIX result above applies to QEMU only.
Hardware source inputs, manifest, log and acceptance JSON are archived at the
repository-root path `results/dross/enlight-netstack3-20261103/` outside this
branch. The launcher was `c36783fd8808cec4a903cadba20faa7a5c974ac3f684a797953c76b667593f04`.

| Native scenario, both QEMU and physical | Frames | Timers | Client SYNs | Injected drops | Data retransmissions | Ring wraps |
| --- | --- | --- | --- | --- | --- | --- |
| Baseline | 63 | 4 | 1 | 0 | 0 | `[1, 1, 1, 1]` |
| Lost SYN | 64 | 5 | 2 | 1 SYN | 0 | `[1, 1, 1, 1]` |
| Lost data | 57 | 5 | 1 | 1 data | 1 | `[1, 1, 1, 1]` |

Both executions used an empty `BootstrapV2` child with no NIC or system
capabilities. Ethernet links and time are simulated within the native process;
entropy comes from real Oscar syscalls. These results validate native core and
binding execution, not a hardware NIC, native network service or POSIX socket
bridge. The 24-CPU machine result is not multithreaded lock-stress coverage.

## Host workload resource observations

The serialized executable counted allocator-requested live bytes for both cores,
the fake bindings, buffers and packet queue. It excludes allocator metadata, RSS,
kernel resources and any proof of graceful OOM behavior.

| Scenario | Live before / after | Peak requested live bytes | Packet high-water | Timer high-water per endpoint |
| --- | --- | --- | --- | --- |
| Baseline | 612 / 612 | 414,886 | 10 | 1 |
| Lost SYN | 1,700 / 1,700 | 415,974 | 10 | 1 |
| Lost data | 1,700 / 1,700 | 415,974 | 3 | 1 |

The executable uses two endpoints, one listener/backlog 1 and two connected
streams. TCP receive/send admission is 16 KiB per direction; the host frontdoor
has 64 slots of at most 2,048 bytes, with 256 observed-timer and 16,384 event-step
guards. These are small workload observations, not a general 16 MiB operating
guarantee. TIME-WAIT advances through logical time without wall-clock sleeps.

Dropping the first SYN caused two client SYN emissions and an extra timer.
Dropping a single client data segment caused a timer and one data retransmission.
The core's TCP-info retransmission counter does not retain handshake retransmits,
so SYN recovery is asserted from emitted packets and fired timers instead.

The native worker uses independent production binding implementations and no
`FakeBindingsCtx` or `testutils`. Its active timer table and frame queues are
bounded, with fixed-capacity TCP rings; infallible passive-open/core allocations
and timer-budget exhaustion can still terminate the worker. It is a finite local
simulation, not a network service, native wait/readiness implementation, NIC
adapter or supervised recovery implementation. No networking performance claim
is made.

## Final extraction and notice review

Repeated `prepare.py --offline` generated byte-identical manifests, and the
subsequent native rebuild/strip reproduced the frozen `d47f1d66…` artifact
exactly (`target/reproducibility-review.json`). A clean online extraction had
also succeeded independently. Imported source, generated manifests, binaries and
caches are ignored under `target/`; `.cargo/config.toml` is reviewable source and
must be included with the other workspace files.

The notice inventory covers 124 external workspace packages, including host,
test and platform-specific dependencies. A native dependency-tree cross-check
found all 46 external versions in its normal/build closure represented in that
inventory, including host build macros (`target/license-inventory-scope.json`).
Available source notices are copied; packages with missing notice files are
reported for manual review. This is not a native-only binary SBOM or a completed
redistribution audit. The pinned Fuchsia root license is preserved separately.
