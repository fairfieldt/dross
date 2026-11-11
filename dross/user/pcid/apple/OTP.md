# J413 read-only topology and OTP gate

Physical ticket 33 identified hallow's actual ChipCommon value `10074387`:
chip `4387`, revision 7, package 0, AXI type 1, core-count field 0. Its complete
group audit passed after measured BAR assignment and the one chip-ID load.
Evidence is `results/apple-m2/20261110-preflight/wifi-registers/native-1/`.
The core-count field is recorded, never used as an enumeration length or as
evidence that there are no cores.

This next increment is source/CPU qualified until a separately recorded
physical acceptance. It reads the chip's EROM pointer and a complete bounded
EROM table, derives a unique GCI register base, and conditionally captures
exactly 368 OTP halfwords. No driver attachment, core reset/passive operation,
firmware, RF, interrupt, requester-route or DMA operation is added.

## Source contract and additional guards

The pinned `struct chipcregs.eromptr` is offset `fc`. Its value must be a
nonzero 4 KiB-aligned 32-bit backplane address. The BCMA scanner bounds an
EROM window to `BCMA_CORE_SIZE`, 4 KiB. Our parser therefore reads at most
1,024 sequential words and accepts at most 64 components as a defensive
resource bound. Neither bound comes from another Mac's topology.

The parser checks paired component identifiers, advertised master-port
descriptors, region port labels, address/size continuation words and checked
64-bit extents. It rejects all-ones reads, truncation, missing canonical
end-of-table, malformed descriptors and overflowing extents. Continuation
payloads are consumed in context: a payload value `f` is not a table end.
Complete topology requires the actual terminal descriptor within the bound.
Raw words survive errors as diagnostic data, without parser authority.

The first regular-slave register base must use an inline 4 KiB or 8 KiB size
encoding, exactly as `brcmf_chip_dmp_get_regaddr` selects it. Explicit-size
descriptors are retained but cannot replace that source-selected base merely
because their decoded size is 4 KiB or 8 KiB. The ChipCommon component must
be unique, Broadcom manufacturer `4bf`, core `800`, with base `18000000`.
GCI must be unique with the same manufacturer and core `840`.

For BCM4387, pinned `brcmf_pcie_read_otp` selects GCI and reads offset `113c`,
`170` halfwords: 736 bytes ending at offset `141c`. Its ChipCommon OTPSEL
write branch does not execute for this chip. The native load is the private
AArch64 `ldrh` helper, not a coalesced 32-bit read.

Our extent check is deliberately stricter than Linux: the whole OTP range
must fit contiguous, unambiguous, nonoverlapping regular-slave regions of
that same unique GCI component and the same port 0. A single 8 KiB region
covers it; a single 4 KiB region does not. Adjacent coverage cannot be
borrowed from another component, wrapper or port. Linux selects its first
inline 4 KiB/8 KiB base without making this complete-extent check. A complete
EROM with only 4 KiB GCI coverage is saved as a diagnostic; OTP is not read.

Linux calls its OTP routine after the full chip attachment path, which can
reset/quiesce cores. This gate copies none of that initialization. Whether
the OTP shadow is available in the retained boot state remains an empirical
question. An unavailable read is a retained failure, not authorization to
reset cores, enable clocks or broaden accepted values.

## Native boundary and custody

The same `Engine` must have completed link, numbering, sizing, assignment
and chip identification. Its private chip receipt, exact actual chip value
and fresh full shared-function snapshot admit discovery. An offline file,
caller-built proof or previous epoch cannot grant the live Engine a phase.
The original finite 2 s monotonic history spans all hardware phases.

Profile 4 remains unchanged: the six page grants and 19 hardware metadata
values are identical. BAR0 CPU page `6c1000000` remains READ-only; no BAR2
mapping is added. Every selector read/store and every BAR0 32-bit or 16-bit
load freshly checks the actual link/controller/reset/COMMAND/identity tuple,
fixed BAR halves and bridge windows. It verifies the actual selector before
each load and preserves raw values if a subsequent clock check fails.

The only additional store is Wi-Fi ECAM offset `80`, using the existing
4 KiB backplane-window mechanism. Its permitted sequence is original
ChipCommon `18000000`, actual EROM page, derived GCI OTP page, then original
ChipCommon. An identical page selection performs no store. Each transition
has a checked source value, bounded fence/store/readback and the same sticky
clock. Bluetooth remains READ-only. No BAR-MMIO store is possible through
this adapter.

Full shared headers, all 64 raw requester-route words and MSI configuration
are checked before discovery, between topology and OTP, and after final
chip/pointer/selector restoration. A successful receipt requires exact
736-byte completion and this final group audit. A fault leaves all group
owners retained; there is no retry, late selector restoration or stop proof.
The native trace bound is raised from 512 to 1,024 entries to cover the
additional group audits without truncation.

These are trusted-code restrictions on page-granular kernel grants. The
carrier is part of the platform TCB; the kernel does not enforce an ECAM
register allowlist. This increment adds no kernel/ABI/schema/workspace
dependency or resource grant.

## Private snapshot and collector

Passing a private optional `@snapshot` channel requests discovery. Omitting
it retains the existing chip-ID milestone. Mandatory hardware/PMGR/pinctrl/
radio roles are unchanged; an optional `@ready` role remains independent.
Before any hardware work, the carrier requires exact `AWOT-ready-v1` with
no handles. This admits the export sink before starting the hardware budget.

The standalone `tools/apple-otp-check` native binary takes exactly
`@snapshot` and `@directory`. It has no device, MMIO, IRQ, DMA or radio
capability. The trusted launcher must provide a fresh Files directory
endpoint confined to a private mode-0700 capture directory, preferably RAM
backed. The Files protocol does not attest its backing storage; this is a
launcher responsibility. The current native FSD is disk backed, so supplying
a RAM endpoint or explicitly selecting a private external-disk destination
is an integration decision, not a kernel change. This Directory variant is
qualified as an existing Files client; it is not the first physical exporter.

The first physical exporter is the separate static Linux `apple-otp-export`
binary. Existing init `start`/`launch` passes its private native bootstrap at
handle 1 with `DROSS_BOOTSTRAP=1`; `dross-rt` marks its channel/object/clock
calls with the existing native syscall bit. It takes only `@snapshot`, with
no pcid, directory, device or other native endpoint. It rejects arguments.
Its trusted code confines filesystem operations to the fixed path
`/tmp/dross-wifi-otp/wifi-otp.snapshot`, creating the directory mode 0700 and
file mode 0600 with exclusive creation. An existing directory or symlink
refuses admission; raw data is never appended to or substituted for an old
capture.

Before creating anything or sending READY, the exporter opens `/tmp` and
requires actual `fstatfs` type `01021994`, the Unix service's RAM tree type.
The LP64 Linux 120-byte `statfs` layout is already checked by repository ABI
tests. Native FSD defaults to read-only unless `%writable=1`; Unix
`mount_root` keeps `/tmp` in RAM for a read-only root, but places it on disk
for a writable root. The runtime check refuses the latter. This avoids
assuming that a pathname or injected directory proves RAM backing. No new
init, FSD, kernel, ABI or schema behavior is required.

The collector exclusively creates relative `wifi-otp.snapshot`, sets mode
0600, checks that it is empty/private, then sends READY. After the bounded
hardware phase, it saves and reads back every received byte before decoding
or parsing, including complete EROM diagnostics and partial/error captures.
It confirms exact bytes with a 16-byte saved ACK containing length and frame
CRC footer. An ACK means saved bytes, not successful hardware discovery.
Unexpected handles, failed writes, wrong permissions/size or readback
mismatch withhold the ACK. No failure causes a hardware retry. Save/delivery
waits are separately bounded software work after the hardware phase. The
hosted exporter checks one sticky finite 5 s clock around every partial file
write/read and metadata operation; any failure withholds the saved ACK.

AWOT version 1 has a 96-byte fixed header, optional complete before/after
group snapshots, sequential EROM words, exact OTP halfwords and CRC32.
The maximum frame is 5,836 bytes, below the actual 64 KiB channel limit.
Lengths, reserved bits, statuses and CRC are checked before data inspection.
The private file contains raw OTP and is not emitted to general kernel logs.

`qualified_data` checks consistency of a complete frame, topology, capture
times, selectors and group state. It does not authenticate hardware origin.
Only a separately frozen native source/artifact chain, private live channel
and actual same-epoch hardware receipt establish that provenance. A crafted
offline file can satisfy data consistency; its success is never native proof.

Only a complete consistent frame is passed to the existing
`driver/apple-wifi::firmware::Otp::parse`. That parser intentionally stops
at the first zero tuple and ignores padding, so parse success alone cannot
prove complete capture. Module/vendor/version can be parsed without naming
firmware. Filename selection is deferred until actual board and antenna data
are supplied; placeholders or another machine's calibration are not used.

## Qualification and physical acceptance

Host RAM tests execute the production Engine through its private chip receipt,
selector transitions, complete capture and final audit. They cover all I/O
failure points, late/regressed clocks, uncertain final loads, malformed and
ambiguous topology, wrong group state, partial frames and exact persistence
ACK failures. Synthetic GCI base `18824000` is not measured hardware data.

`tools/apple-otp-check/check.py` compiles the actual pinned Linux
`brcmf_chip_dmp_get_desc`, `get_regaddr`, whole EROM scanner and whole
`brcmf_pcie_read_otp` against bounded RAM stubs. It compares 2,560 core
vectors and the exact 368 halfword addresses/data with production Rust.
Dead ChipCommon-only helpers abort if reached for the BCM4387 fixture.
Our stricter cardinality, coverage, group and deadline checks remain separate.

`check-cpu.py` executes production parser/frame/collector data handling and
the identical native `ldrh` helper in a four-core AArch64 HVF guest, using
ordinary RAM and synthetic tuples. It also launches the actual static Linux
export peer through init/unixd, verifies RAM `fstatfs` and private file
creation, delivers the private channel frame, reads it back and confirms the
saved ACK. It has no hardware capabilities and does not prove T8112 MMIO,
native provenance, OTP availability or DMA safety.
Primary evidence lives in `results/apple-m2/20261110-preflight/wifi-otp/`.

Physical acceptance requires independently reviewed frozen source/artifacts,
same-epoch complete raw EROM and derived unique GCI coverage, exact 368
native halfword loads, private snapshot readback, actual final selector and
group audit, continued wired USB/Ethernet response and observed installed
m1n1 recovery under the root runner's own hardware lease. A diagnostic-only
result remains useful evidence but does not pass OTP acceptance. Shared
PCIe DART/MSI/stop qualification, firmware/calibration/regulatory admission
and networking still precede any operational Wi-Fi or RF claim.

## Build and compose the hosted exporter

The standalone tool has its own workspace/lock and does not modify either
shared workspace. With Rust's bundled `rust-lld` on PATH:

```sh
CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld \
RUSTFLAGS='-C link-self-contained=yes -C target-feature=+crt-static -C relocation-model=static -C link-arg=-no-pie -C link-arg=-zmax-page-size=4096' \
cargo build --offline --locked --release \
  --manifest-path dross/user/pcid/tools/apple-otp-check/Cargo.toml \
  --features export --bin apple-otp-export \
  --target aarch64-unknown-linux-musl \
  --target-dir target/apple-m2/wifi-otp/export
```

Pack the verified static AArch64 EXEC ELF as module `apple-otp-export` beside
the existing init/unixd/read-only filesystem baseline and the matching frozen
native carrier. Its load segments may be compacted with the existing
`dross/rv64/module.py`, preserving the program headers and entry point. Add a
fresh channel and launch the exporter before the existing carrier line:

```text
channel wifiotp
start apple-otp-export @wifiotp=snapshot
```

Append `@wifiotp=snapshot` to that carrier's existing `native apple-pcie-link`
line; retain all four mandatory owner endpoints and the existing optional
ready endpoint. No hardware endpoint goes to the exporter. The carrier's
admission wait proves that exporter bootstrap, RAM check and exclusive file
creation finished before hardware work. Afterward, retrieve the private file
through the existing wired SSH connection before watchdog recovery. Root
must bind the retrieved bytes/hash, native source/artifact identity and
same-epoch hardware logs in physical acceptance. The offline decoder prints
its explicit data-only scope and cannot replace that native proof.

## Pinned primary references

Aurora/Linux `fc0a069587a6588426d9d9a87b6ad45389ef629d`:
[chip recognition and EROM](https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/drivers/net/wireless/broadcom/brcm80211/brcmfmac/chip.c),
[BCM4387 OTP path](https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/drivers/net/wireless/broadcom/brcm80211/brcmfmac/pcie.c),
[ChipCommon layout](https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/drivers/net/wireless/broadcom/brcm80211/include/chipcommon.h),
[BCMA IDs and bound](https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/include/linux/bcma/bcma.h),
[BCMA scan](https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/drivers/bcma/scan.c),
[descriptor definitions](https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/drivers/bcma/scan.h).
All source lengths and SHA256 values are retained in the primary
`wifi-otp/references.json`; downloaded source copies remain disposable.
