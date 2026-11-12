# Modem WLAN user-PD prerequisite

The first guarded Dross discovery cohort physically established the private
modem GLINK edge, IPCRTR, peer HELLO and real modem server advertisements.
It did not discover WLFW45/version1. Its7.9s checker duration is consistent with
MSS startup plus the fixed6s discovery window; the old error conversion obscures
a poll Deadline as Busy. The diagnostic-only follow-up preserves all predicates
and records raw errors, actual times and bounded service metadata on failure.
Exact source/camera records are under primary
`results/oneplus-6/port-20261111/wlfw-discovery-1/` and `wifi/`.

The matching public OTA contains:

- `modemuw.jsn`,713B,SHA256e75d94b61df3e86c5b3f7a976d93f726cb85f2b897a8ea80a0924b9bb9c1a3bf:
  domain `msm/modem/wlan_pd`, instance180, service `wlan/fw`.
- `wlanmdsp.mbn`,3035876B,SHA2566c1490cd0af190f61622ffba6a74060fb81b7dafbe022d87e0fc3bb30a506265:
  monolithic ELF32/Hexagon. Its pathname also occurs in the matching signed
  modem.b03/b26 payloads; modem.b16 contains the TFTP client module names.

These are reproducible public firmware inputs, retained outside Git under the
active task target with the official OTA's extraction/hash manifest. They are
not factory calibration or permission to load arbitrary firmware.

The [matching R11 ICNSS source](https://github.com/OnePlusOSS/android_kernel_oneplus_sdm845/blob/1f584f0fefc7a67853f95b00880847a0d4302d1c/drivers/soc/qcom/icnss.c)
registers for WLFW45/version1/instance0 arrival, then connects and powers the
WLAN hardware before MSA requests. Its restart locator requests the WLAN
service's protection-domain location. It does not directly start an ADSP
firmware image to produce this endpoint. The actual upstream SNOC driver
likewise registers a WLFW lookup and an mpss restart notifier before reacting
to service arrival.

The SDM845 [linux-firmware change eebade24](https://kernel.googlesource.com/pub/scm/linux/kernel/git/iwlwifi/linux-firmware/+/eebade24ca4231fc6593f10590adaeaf5c2f5d2c)
explicitly identifies tqftpserv as the loader's source for wlanmdsp. The actual
[linux-msm server eb4b9a04](https://github.com/linux-msm/tqftpserv/blob/eb4b9a04ff92d2753ededf32cc3b6ed287f6e29b/tqftpserv.c)
publishes QRTR service4096/version1/instance0, receives RRQ file/option requests,
and serves the requested data on a separately owned transfer port. Its
[documented firmware namespace](https://github.com/linux-msm/tqftpserv/blob/eb4b9a04ff92d2753ededf32cc3b6ed287f6e29b/README.md)
includes a read-only firmware path; arbitrary filesystem access and write
support are broader than this Dross milestone needs.

This establishes a concrete source-qualified missing host service, rather than
a reason to extend a wait. At the diagnostic2 checkpoint the handset had not yet requested that file from
a Dross TFTP server: that image published no such service. The subsequent
software-qualified image adds it and physically published its advertisement,
but received zero requests. RMTFS, PD-mapper or other
modem prerequisites have not been ruled out by this evidence; add them only
from an actual qualified dependency/request, not as blind bringup actions.

`src/tftp.rs` is registered with the fixed wlanmdsp RRQ parser and bounded
read/OACK/DATA plans. `discovery_tftp.rs` connects it to the real kernel-owned
GLINK edge under the same finite guard; source/software qualification has passed.
Its first physical cohort published the fixed advertisement and the peer
returned GLINK completion, but produced zero file requests. No transfer or
WLFW45/v1 endpoint has been established. Advertisement completion does not
prove that the remote namespace registered a usable service.
Limits include64 blocks/512KiB per window, no block-number rollover, no arbitrary
path or WRQ, and explicit current-peer ACK correlation by the platform. The
retained immutable asset owner must remain held across every plan/publication.
Publication begins before effects; a separate successful whole-packet receipt
is required before an ACK can retire that packet. Unknown publication quarantines
and cannot be canceled/replayed. TFTP completion is not firmware authentication,
WLFW readiness or a network connection.

`TFTP-UPSTREAM.json` pins the actual server source. `tools/check-tftp.py`
executes its real option parser, OACK encoder and DATA encoder with instrumented
file/socket boundaries, then compares Rust wire bytes. Six tests cover the
namespace, malformed/oversized options, stat termination, partial/unsent ACKs,
zero-length EOF, no rollover and uncertainty retention. The current upstream
parser rejects explicit rsize0 although its README contains an older example
with that value; this discrepancy is recorded rather than silently choosing an
unverified compatibility path. Numeric inputs use a strict ASCII-decimal subset.

The parent reviewed the fixed typed
immutable-input contract, retained MSS/process/SMEM custody, the fixed listener
and private per-transfer port ownership, bounded QRTR demultiplexing and exact
advertisement/payload publication sequence. Actual registered AArch64 kernel
and native checker, boundary/publication and x86/RV checks pass. No raw protocol/range/VMID operands,
new QMI writes, longer watchdog window or user-visible network claim is enabled
by this foundation.


The first TFTP cohort ended within the unchanged6s guard with advertised=true,
requests0/rejected0/sent_bytes0/finished0, the same four remote advertisements
and no45 candidate. Authorized Android ADB returned in40.14s without manual
recovery. This narrows the next investigation to source-qualified namespace
handling or a prior modem dependency; neither a longer wait nor speculative
additional services is justified by this result.

The matching signed OEM loader also has a concrete earlier domain-locator
gate: it requests `kernel/elf_loader`, matches `msm/modem/wlan_pd` and waits
for success before the first RFS stat. [LOCATOR-PROPOSAL.md](LOCATOR-PROPOSAL.md)
records reproducible binary/control-flow checks and the exact fixed metadata
proposal. The pinned host publishes service64/version257/instance0 as raw0x101;
TFTPraw1 remains correct. The locator source is integrated and software qualified; its first physical
diagnostic is pending.
It reports location metadata only, with no fabricated PD-UP or Ready state.
