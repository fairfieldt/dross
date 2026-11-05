# Private Wi-Fi disconnect and rejoin

Optional bootstrap handle `power` enables a retained owner only in persistent
`station` mode with an `ethernet` capability. The canonical builder does not wire
this private endpoint automatically. Boot109 accepts the private S0
disconnect/reinitialize/rejoin path and exact data before/after. Boot111
separately accepts the current no-power branch's data/EOF cleanup on that same
driver. Boot113 accepts optional coordinator integration for the S0 ACPI-abort
graph. Actual S3 and canonical desktop wiring remain separate targets.

This follows Linux's non-WoW lifecycle: disconnect and stop the device, then
reinitialize and establish a new authenticated association. No association,
firmware state, old temporal keys or packet numbers are restored. Credentials
remain in the existing private erased-on-drop owner; their bootstrap memory
capability is unmapped/closed as before. Nothing secret is logged or placed in
arguments, replies or tracked fixtures.

Requests are exactly 16 bytes with no attached handles:

| Bytes | Meaning |
|---|---|
|0..4|`WIP1`|
|4..8|LE u32 opcode: 1 Pause, 2 Resume|
|8..16|LE u64 nonzero, strictly increasing sequence|

Replies are exactly 32 bytes:

| Bytes | Meaning |
|---|---|
|0..4|`WIA1`|
|4..8|echoed opcode|
|8..16|echoed sequence|
|16..20|LE i32 status: 0 success, otherwise negative dross error|
|20..24|LE u32 state: 0 Running, 1 Paused, 2 Failed|
|24..32|eight zero reserved bytes|

Malformed, attached, zero/stale sequence and altered replay requests cause no
hardware operation. Only the newest exact replay is cached. Illegal transitions
return Busy/current state. Any uncertain operation or asynchronous failure is
terminal Failed and supersedes cached/queued success. A failed owner performs
no further MMIO/PCI access. It retains its process, device, BAR mapping, DMA
domain, rings, buffers, firmware, OETH endpoint and private credentials.

A healthy Running read-side control EOF with no undelivered reply detaches
only the private endpoint. Paused/Failed EOF or an uncertain transition reply
retains quarantine. OETH closure with this retained owner also stops the active
station and retains terminal ownership; it does not release capabilities during
a possible coordinated transition. A quiet duplicate of the same PCI endpoint
prevents an SDK timeout from releasing the server's owner through accidental
EOF; timed-out connections are never reused.

Pause runs on the same thread between complete packet/timer operations:

1. Prepare an unprotected legacy station-leaving notification (PMF-required
   peers are unsupported), close/erase RSN state, drop bounded old Ethernet
   queues and retain an ordered link-down notification.
2. Submit that management notification. Require management FIFO empty before
   TXPAUSE, mask/check all device interrupt sources, require both host TX
   producers consumed, request RXDMA release and prove RXDMA_IDLE.
3. Restore the saved coexistence grants, run the existing bounded MAC power-off
   sequence and require its documented off signature, CR=ea.
4. Disable/check PCI MSI/MSI-X, set INTx Disable, then clear/read back BME.
   Only now acknowledge Paused. No ring or mapping is retired.

While Paused/Failed, only cached control, bounded OETH queue handling and kernel
notification waits run. There is no radio, firmware, GPIO or PCI polling. Frames
arriving from netd while down are dropped; higher network layers own retries.
Link notifications stay ordered under backpressure and do not delay quiescence.

Resume is the trusted coordinator's attestation that firmware, IOMMU, PCI and
interrupt restoration/thaw are complete. It validates PCI identity/class, D0,
the retained BAR, interrupt-disable state and BME-off command. An identical
BME-off command write proves the public PCI mutation gate is open before MMIO.
An early Busy/timeout quarantines the already-paused owner without device I/O.

It then uses the existing normal MAC/3081 firmware, retained PCI ring setup,
unchanged MAC/BB/AGC/RF initialization, H2C startup, US/RFE5/channel48 gain plan,
coexistence setup, complete GAPK/IQK/DPK and gain readback. The paired RXDMA
release-clear primitive restarts RX only after valid rings/radio initialization.
The private configuration selects a matching AP, and a new RSN session performs
fresh authentication, association and WPA2/CCMP authorization. Only then is link
up queued and Running acknowledged. All resume stages share a 60-second
deadline; a caller should allow 70 seconds for bounded failure cleanup as well.
No WoW, radio wake or TCP continuity is claimed.

Any active initialization/transport failure uses the existing bounded owned
MAC/BME shutdown before terminal quarantine where possible. Failed cleanup
does not produce Paused/Running success and never licenses backing release.
No cleanup MMIO is attempted after a held pause unless the thaw gate succeeded.

Build/check from `driver/wifi`:

```sh
cargo test --locked --target-dir ../../target/deck-wifi-pm-host
cargo build --release --features native --locked --target x86_64-unknown-none \
  --target-dir ../../target/deck-wifi-pm-none
```

The isolated `wifi-pmcheck` fixture owns only the private channel. It neither
opens a device nor duplicates/steals the OETH peer:

```text
channel wifi-power
native deck-wifi @wifi-power=power [existing private station/OETH bootstrap]
native-check wifi-pmcheck 0 @wifi-power=power
```

The fixture waits for Pause (including initial boot), checks an identical
replay, requests Resume/new authorization, checks its identical replay, and
closes the healthy Running control endpoint. It may also acknowledge optional
`ready` with exact bytes `wifi-pmcheck ready\n`. Keep netd on the original Wi-Fi
OETH peer and a separate wired debug endpoint. Full native PM acceptance needs
the actual DMA/MAC/PCI proofs, fresh WPA2 authorization, healthy EOF detach and
an exact Wi-Fi data transfer afterward. A fixture exit alone is not data or
actual S3 acceptance.

## Two independent network services for the data proof

The Unix personality permits only one live ONET registration. Keep that on
the wired `.206` netd/dropbear debug path. The second netd uses Wi-Fi `.94`
with only its native LISTEN factory and no `service`/ONET capability. The
`wifi-pm-datacheck` witness receives that factory and the private power peer;
it never receives OETH or opens a PCI device. It immediately closes init's
otherwise automatic unused PCI connection, if present.

The test repacker can add this group to the existing wired image. The original
`netservice network`, USB `ethernet`/`netready` channels, `.206` netd and dropbear
remain its debug path; no second `netservice` is declared:

```text
channel wifi-ethernet
channel wifi-power
channel wifi-listen
channel wifi-netready
channel wifi-proof-ready
native deck-wifi @wifi-ethernet=ethernet @wifi-power=power @module/rtw8822c_fw.bin=file/rtw8822c_fw.bin @module/wifi.credentials=wifi/credentials %wifi-mode=station %wifi-country=US %wifi-channel=48
native unix-netd @wifi-ethernet=ethernet @wifi-listen=native/listen @wifi-netready=ready %ip=192.168.0.94 %prefix=24 %gateway=192.168.0.1
wait wifi-netready 15000
native wifi-pm-datacheck @wifi-listen=listen @wifi-power=power @wifi-proof-ready=ready %ip=192.168.0.94
require wifi-proof-ready 390000 776966692d706d2d64617461636865636b2072656164790a
```

Use ordinary transferred endpoints, not `@+` duplicates. The credential module
and containing image retain the existing private packaging/manifest rules.
The data fixture owns no firmware or credential capability. Preserve watchdog
feeding throughout the test's bounded waits.

The native witness verifies factory LISTEN-only rights and its concrete local
address. It listens on port37002, checks every byte of an 8 MiB phase-specific
pattern and echoes it. It requires peer EOF, shuts down sending and closes both
stream/listener capabilities. A separate port37004 barrier then confirms that
the host received EOF and closed the original OS socket; the witness requires
the exact `WFC1\0\0\0\0` marker and peer EOF and closes those endpoints before
issuing Pause. No sleep or unobservable TCP-state assumption substitutes for
that boundary. After exact Pause replay,
Resume/new authorization and exact Resume replay, a fresh listener on port37003
does a distinct 8 MiB echo. Different ports avoid TIME_WAIT/bind-reuse guesses;
no proof TCP connection spans Pause.

Run the host-side client concurrently with the image:

```sh
python3 driver/wifi/scripts/pm-echo-client.py 192.168.0.94 /path/to/results/wifi-pm-echo.json
```

It verifies a phase/length header, compares all echoed bytes, records both
SHA-256 values and the concrete local/peer endpoints, and requires EOF. Only
connection establishment is retried. An uncertain payload write/read is never
reconnected or replayed. Native phases are bounded120s each; the control cycle
retains its30s Pause/70s Resume bounds. The closed-connection barrier is
bounded30s. The overall init require allows390s.

After both proofs, the witness closes the healthy Running power endpoint,
logs PASS and acknowledges exact `wifi-pm-datacheck ready\n`. It stays alive
holding only the original native factory and a kernel notification until
controlled reset; otherwise native-only netd would correctly exit and close
OETH when its final factory disappeared. No stream/listener survives, and no
further service/device operations occur. This is `native`+`require`, not a
`native-check` exit0 claim.

The accepted ABI59 driver passes46 Rust tests. The paired netd parser/counter
helper passes two standalone host tests. The host client passes nine CPU tests
(including the original four socketpair checks); the Terminal HTTP wrapper
passes ten fake-child/pipe tests without a TCP listener or physical access.

Boot100 used the frozen ABI59 driver `a54fb0ae` and data witness `ae53a235`.
Cold WPA2 authorization completed at5.229s and the native-only listener was
ready, but no TCP peer was accepted before its120s deadline. Wired debug
traffic passed. No phase0 payload, Pause or Resume ran; this is a pre-data,
pre-PM timeout, not an observed Wi-Fi PM failure. Evidence is
`results/deck-20261104/boot100/native-failure-log.txt`.

The diagnostic build logs the first successfully delivered OETH
LinkUp, first authorized Ethernet ARP RX and submitted ARP TX, saturating ARP
counts and one terminal OETH/RSN snapshot. The paired netd logs actual link
transitions and first OETH ARP RX/TX. The RFC826 parser is observational only:
it cannot accept, reject, mutate or reroute a packet. Each process/retained port
logs at most one ARP header per direction; no payload, SSID, key or credential
is logged. Boot105 proved actual LinkUp delivery and authorized ARP RX but its
worker-host Python connector failed independently on SteamOS as well. It ran
no data phase or PM transition. User-launched Terminal execution supplied the
working connector; the wrapper runs only the fixed, hash-validated client on
an explicit request. See `dross/deck/wifi-test-server.md`.

## Boot109 accepted boundary

Native108 first proved cold current-`Port` data and the closed-connection
barrier, then failed Pause before DMA stop: the descriptor allowlist rejected
the generated26-byte deauthentication subtype0xc0. The only native-source
change for109 admits the intended unprotected, flags-zero reason3 frame with
valid unicast station/AP addresses and matching BSSID. Real
`Peer::deauthentication` output matches the unchanged Linux descriptor oracle;
malformed length/flags/reason/fragment/address and DMA bounds are checked.
Other descriptor, radio, crypto, queue and PM policy stayed unchanged.

Frozen driver `653c07618b5850bc4f1955dc3536a27b93754c6cb530687188c2340cca7641ff`
and unchanged netd/witness passed boot109 on LCD RTL8822CE RFE5, US/channel48:

| Proof | Evidence |
|---|---|
| Cold TCP37002 | Exact8MiB RX/echo, EOF; host43.802s |
| Closed TCP boundary | Original stream/listener closed, exact37004 marker+EOF at50.599307s native |
| Paused | RSN erased, TX/RX idle, MAC/IRQs/BME off, backing retained; status0 at50.605577s, exact sequence1 replay |
| Running | Fresh firmware/radio/RFK and WPA2 authorization; status0 at53.840419s, exact sequence2 replay |
| Fresh TCP37003 | Exact8MiB RX/echo, EOF; host47.696s including establishment retry |
| Completion | Healthy Running power EOF detached; exact init ready at98.284556s, original factory retained |

Host job `ff34d6b7b2294a7bb20e2d3ae29cd576` exited0 with `passed:true`.
Cold sent/echo SHA256 was
`772bf09c115d79814e04c2a6512687a333faec5fe6a3bc2614fc502a67c57a71`;
post-rejoin was
`eae62b78713691c8677456c013c158abd36509174363eb32dd457a23ba4745e1`.
The post-rejoin endpoint needed two establishment attempts, with one timeout
before any stream/payload existed; no payload was replayed. Host and native
checks agree on32MiB total checked payload. Wired `.206` remained the sole
ONET/debug service; `.94` used only the native LISTEN factory.

Evidence: `results/deck-20261104/boot109/acceptance.json`,
`native-latest-log.txt` and the archived host job files. This accepts private
S0 quiescence/reinitialization/rejoin and fresh data on the retained owner.
No system suspend syscall ran. It proves neither actual S3 nor WoWLAN, retained
association, same-TCP continuity or the ordinary cleanup branch; the latter
was separately tested in boot111 below.
See [SOURCEPLAN.md](SOURCEPLAN.md) for coordinator and canonical wiring tests.

## Boot111 ordinary data and EOF acceptance

Boot111 reused the exact109 driver (`653c0761…`), firmware, netd and host
client, with no private power handle or WIP1 call. New native fixture
`wifi-datacheck` (`982a7627…`) waited for exact netd readiness before describing
its sole LISTEN factory. It performed both8MiB-per-direction echo phases and
the closed-connection barrier without a PM transition. Before dropping the
factory, the final stream waited on INFO/OBSERVE for TCP state Close with no
error, so OETH EOF could not discard the queued FIN. It uses the existing120s
phase deadline rather than a delay or a changed host protocol.

Final TCP close was acknowledged at101.145836s, data PASS at101.147183s,
MAC-off at101.172979s, driver exit0 at101.174238s, exact data acknowledgement
at101.174414s and PCI03:00.0 release at101.174785s. Init ran the ordinary
driver with `native-check` and required the independent data ACK; neither a
data log nor EOF alone could satisfy both conditions.

Host job `63305fc549ff4bd99a4c7a32270731dc` exited0 with both SHA/EOF checks
passed (32MiB checked payload). Wired `.206` stayed the sole ONET/debug path;
Wi-Fi `.94` remained native LISTEN-only. Three controller/readiness/drop/failure
tests, seven init endpoint/deadlock/ACK checks and the native ABI59 fixture
build passed. Evidence is `results/deck-20261104/boot111/acceptance.json` and
its native/host archives. This accepts the current ordinary driver branch;
it does not establish canonical Wi-Fi ONET/desktop wiring or system S3.

## Optional full-graph coordinator

The isolated `system-pmcheck` integration owns the sole power peer. It pauses
Wi-Fi after touch and before GPU/USB/PCI, then rejoins after firmware/PCI and
GPU/USB restoration, before touch/window clients. Missing or malformed WIA1
replies stop the graph. Omitting the Wi-Fi handle leaves the original stage
trace unchanged. Boot113 accepts preparation-only `acpi-abort`; S3 and
canonical desktop integration remain unaccepted.

The separate `wifi-system-datacheck` witness sends no WIP1. It proves first
data and the closed-connection barrier before allowing coordinator launch,
keeps the original LISTEN factory, consumes exact full-graph-ready, then proves
new data/EOF/final TCP close and emits its distinct ready marker. Init requires
both coordinator exit0 and that final marker. Only the wired debug netd owns
ONET; Wi-Fi uses native LISTEN. The reviewed private image preserves boot110
cold GPU/window/storage/input gates and its no-sleep-write kernel, with no
actual ENTER or PCI Freeze stages. See [SOURCEPLAN.md](SOURCEPLAN.md).

Boot113 passed with driver653c unchanged, coordinator1548 and data witnessa943.
The host-closed barrier preceded WifiPause; both USB controllers resumed before
fresh WPA2 authorization/Running and the full graph ACK. Both8MiB-per-direction
phases, EOF and host SHA256 passed with job
`9789298207214cd58f911d43534ceac8`/exit0. Final data ACK, healthy Running power
EOF, retained Vulkan pixels, later window checks and exact1MiB wired data also
passed. The original factory/DMA/OETH remained owned. SteamOS return was
verified with noBootNext and unchanged BootOrder. Evidence:
`results/deck-20261104/boot113/acceptance.json` and `host-proof/`. This is S0
disconnect/rejoin within the integrated graph; no kernel/PCI freeze or actual
sleep stage ran, and no association/TCP continuity is claimed.
