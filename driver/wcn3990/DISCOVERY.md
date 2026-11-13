# Fixed native WLFW discovery

The fixed MSS startup physically passed on the OnePlus6/OOS11.1.2.2. Its
status-only122 retains an authenticated modem privately; it creates no GLINK
handle. The separately reviewed123 integration now compiles in the production
kernel. The first hardware cohort established the private GLINK/IPCRTR edge, HELLO and
real modem server advertisements; it selected no WLFW45/v1 endpoint and
transferred no Wi-Fi traffic.

The same process holds acknowledged power3, starts immutable OEM MBA/MPSS with
153 (`MSS_START`), then calls `wlfw_discover(exact_authority, immutable_wlanmdsp)`. Its four
reserved operands must be zero. The exact public OEM asset and zero page padding
are verified before any host firmware-service advertisement. The kernel repeats fixed Kind/base/size validation, requires the actual
same-process retained Running receipt, live power, quiet modem watchdog and
qualified SMP2P ready, then borrows the independent one-shot6s guard. A whole6s
window plus1s margin must remain; it cannot pet, extend or replace the watchdog.

Only the admitted stock modem edge is accepted: SMEM86000000+200000,
IPC1799000c mask1000, SPI449/INTID481, IPCRTR/mpss/smem link1/version1. IRQ481 is
bound before publication. The kernel owns lock3 allocator metadata and fresh
478/479 descriptor/TXFIFO publication; RX480 must actually appear. No physical
address, VMID, epoch, node, packet or FIFO handle crosses123. Every payload
operation rechecks the guard, actual power and modem watchdog; every loop also
observes source SMP2P restart/fatal/ready withdrawal.

The endpoint negotiates GLINK1, opens IPCRTR, advertises bounded receive intents
and waits for actual peer transmit intents. R11 offers only featureBIT(2), which
intersects hostBIT(0) to zero. RX_DONE14 remains valid only for an actually
outstanding matching remote intent/channel, independently of that feature bit.
Zero-feature local receive intents are consumed once; genuine peer requests
allocate additional bounded intents. Unknown TX effects poison the executor and
never replay a possibly published frame.

The fixed bridge uses source-defined R11 control port0000ffff and initial HELLO
destination0. It serves only the exact verified wlanmdsp asset through the fixed private TFTP
service; incoming paths cannot widen the asset. It sends a legacy v1 HELLO, which the actual R11 negotiation body
leaves at version1; R11 automatically sends its server list after HELLO. It does
not send modern NEW_LOOKUP10, absent from this source's control switch. Only an
actual service45/version1 advertisement after peer HELLO and drained protocol
queues can finish. No QMI host capability, MSA assignment, board download or WLAN
mode request is sent by this milestone.

The private session is retained before its first allocator/index mutation. The
actual process handle entry is installed Pending before healthy guard handback;
only then does atomic publication become Ready. Failed insertion, failed guard,
timeout, peer restart, protocol error or abandoned acquisition quarantines and
retains all custody until reset. The opaque process-bound object has no TRANSFER
right. Closing it cannot power down the remote or free its active SMEM resources.

Qualification commands, from the repository root:

```
python3 driver/wcn3990/tools/check-discovery.py --reference target/phone-wifi/glink-reference --out target/phone-wifi/discovery-source
python3 driver/wcn3990/tools/check-rx-done.py --upstream target/phone-wifi/reference --r11 target/phone-wifi/oneplus-reference --out target/phone-wifi/rx-done-source
python3 driver/wcn3990/tools/check-wlfw.py --out target/phone-wifi/wlfw-boundary
python3 driver/qcom-mss/tools/check-kernel.py --out target/phone-wifi/wlfw-kernel-host
cargo test --locked --manifest-path driver/wcn3990/Cargo.toml --target-dir target/phone-wifi/discovery-tests
```

The source oracles compile actual pinned R11 HELLO/checksum/version/header and
RX_DONE dispatch bodies, and Linux's actual RX_DONE channel/intent implementation.
Rust protocol tests execute the real Endpoint/Router over a modeled FIFO. The
publication harness executes actual syscall 154 (`WLFW_DISCOVER`) dispatch, authority helper,
HandleTable, IncomingHandles, production rights arm, nonblocking notification
drain and Publication::Attempt; account charges and hardware acquisition/guard
outcomes are instrumented. The production backend separately compiles unchanged
on host/AArch64 with refusal-only shared owners; no synthetic positive MSS proof
is supplied. Actual production kernel/checker AArch64 builds and shared x86/RV
checks cover the registered integration. These checks authorize no physical claim.

Durable commands, logs and source/artifact hashes belong in
`results/oneplus-6/port-20261111/wifi/`. Parent owns the first finite guarded
hardware cohort and camera evidence. That result must establish actual480,
GLINK/IPCRTR negotiation and service45/v1 before any radio initialization follows.

The source-qualified modem WLAN user-PD/file-service prerequisite and its
current implementation boundary are in [WLAN-PREREQUISITES.md](WLAN-PREREQUISITES.md).
