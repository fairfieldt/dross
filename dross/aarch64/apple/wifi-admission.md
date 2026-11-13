# J413 offline Wi-Fi asset admission

`wifi-admission.py` checks the captured hardware identity against prepared Apple
firmware assets. It has no device, firmware-upload, DMA, network or RF interface.
The native acceptance receipt is separately supplied evidence, not an
authenticated capability. A file, CRC or successful host parser cannot establish
native hardware provenance by itself.

The host Rust helper reuses the production bounded EROM parser directly. It
requires a complete table, one source-selected GCI component and full coverage
of the 368-halfword OTP interval. It reads only bounded EROM bytes from stdin.
The Python gate also requires the original complete AWOT receipt, unchanged
before/after function group, disabled BME/MSI/RID routing, the original monotonic
deadline and the separately recorded native save/readback/ACK/source checks.
Whole group equality is deliberately stricter than the runtime stable masks;
this tool introduces no new status-bit exception.

## Observed hallow inputs

Ticket 42 captured 190 EROM words and 31 components. The unique Broadcom GCI is at
word 84: CIA `4bf84001`, CIB `13000201`, address `18010015`. Its regular-slave
port 0 inline 8 KiB aperture is `[0x18010000,0x18012000)`. The exact OTP interval
`[0x1801113c,0x1801141c)` lies inside that aperture. This does not depend on the
chip-ID core-count field, another core's region or a guessed extension.

The actual chip is BCM4387 revision 7; SYS_VENDOR says `s=C2`, module `TPHN`,
vendor `u`, version `4.7`. Pinned J413 DTS gives board `apple,hokkaido`;
board-id is 0x28. The separately retained loader ADT antenna is `X0`, decoded
from eight bytes at offset 8 of the 16-byte property. DTS placeholder `XX` and
placeholder MAC data are rejected. The six-byte platform MAC and 2216-byte
calibration are recorded by private file path/hash/length; their contents are
not copied into the receipt.

## Coverage proved by the retained extraction inventory

All four prepared files use the prefix
`brcm/brcmfmac4387c2-pcie.apple,hokkaido`:

| Suffix | Bytes | Exact raw input |
| --- | ---: | --- |
| `.bin` | 1568607 | `C-4387__s-C2/hokkaido-X0.trx` |
| `.clm_blob` | 44312 | `C-4387__s-C2/hokkaido-X0.clmb` |
| `.txcap_blob` | 875 | `C-4387__s-C2/hokkaido-X0.txcb` |
| `.txt` | 13379 | `C-4387__s-C2/P-hokkaido-X0_M-TPHN_V-u__m-4.7.txt` |

The exact antenna binary inputs equal their prepared files byte for byte.
Exact NVRAM input is 13380 bytes, SHA256
`348a8d7a29e23e28038ed903af2fedda46f4124b88940bdb598f7b1da98d602b`.
It is hash-identical to the representative raw `P-hokkaido_M-TPHN_V-u__m-2.1.txt`
chosen by the pinned Asahi preprocessor. Applying the same deterministic
`process_nvram` transform therefore produces the same normalized 13379-byte
file, SHA256 `542b9c536335f5e1015446379e643353e3c7e68b23d167164ae1150f66e01bd1`.
The raw inputs were deleted after the qualified extraction. This equality
proof uses its retained inventory and producer receipt; it does not claim a
new raw-file read or a fresh normalization run.

The actual extraction used producer SHA256 `358c3abe…`, as its manifest records.
Root subsequently tightened only host download/metadata bounds and adopted the
successor at commit `f96b16d9`; no Apple download or preprocessing was repeated.
The primary `wifi-firmware-source/bounded-fetch-1/root-adoption.json` preserves
that distinction and verifies the existing20 asset hashes. This gate requires
the actual extraction's original producer identity rather than attributing old
network traffic to the corrected source.

The source filename order is module/vendor/version/antenna, then progressively
less specific board variants, then the generic final name. All four currently
resolve at board-only index 5. That resolution is admitted only because the
exact observed raw input is present and content-equivalent. A generic file's
existence alone is insufficient. No files from other board families are used.

## Reproduce

Run from the active checkout. Keep the 20 candidates from the extraction while
this step consumes them. The BaseSystem image is already detached and removed.

```sh
mkdir -p target/apple-m2/wifi-asset-admission/bin
rustc --edition=2024 -C opt-level=2 dross/aarch64/apple/wifi-topology-check.rs \
  -o target/apple-m2/wifi-asset-admission/bin/wifi-topology-check
python3 -B dross/aarch64/apple/test-wifi-admission.py \
  --evidence /Users/fairfieldt/dev/dross/results/apple-m2/20261110-preflight \
  --candidates target/apple-m2/wifi-firmware/extract-2/candidates \
  --topology-check target/apple-m2/wifi-asset-admission/bin/wifi-topology-check
python3 -B dross/aarch64/apple/wifi-admission.py \
  --capture /Users/fairfieldt/dev/dross/results/apple-m2/20261110-preflight/wifi-otp/native-3/snapshot/stdout.bin \
  --native-acceptance /Users/fairfieldt/dev/dross/results/apple-m2/20261110-preflight/wifi-otp/native-3/acceptance.json \
  --boot-data /Users/fairfieldt/dev/dross/results/apple-m2/20261110-preflight/wifi-otp/boot-data-1 \
  --asset-manifest /Users/fairfieldt/dev/dross/results/apple-m2/20261110-preflight/wifi-firmware-source/extract-2/manifest.json \
  --candidates target/apple-m2/wifi-firmware/extract-2/candidates \
  --topology-check target/apple-m2/wifi-asset-admission/bin/wifi-topology-check \
  --out /Users/fairfieldt/dev/dross/results/apple-m2/20261110-preflight/wifi-asset-admission/admission.json
```

Use a fresh receipt filename on a later run. Tests include every truncated
actual frame, CRC/fault/deadline/group failures, ambiguous GCI, insufficient GCI
coverage, malformed OTP, placeholder antenna, invalid MAC, absent calibration,
missing exact variant despite a generic candidate, changed representative/
candidate hashes and altered preprocessing source identity.

Remove the helper executable after the last review consumer. The source and
retained receipts regenerate it; no runtime packet or shared kernel is needed.

## Source boundaries and remaining work

- Asahi installer `e93743d52178b3e26e428fa05174ef549abf30cb`,
  `asahi_firmware/wifi.py`: filename dimensions, equal-content pruning and
  deterministic NVRAM normalization. `wifi-firmware.py` binds the Apple13.5
  J413 BaseSystem digest, read-only mount and exact output hashes.
- Linux driver `fc0a069587a6588426d9d9a87b6ad45389ef629d`, brcmfmac `pcie.c`
  lines 119,2639–2677 and `firmware.c` lines 648–675: 4387C2 mapping and candidate
  order. Existing `driver/apple-wifi/src/firmware.rs` supplies the same ordered
  filenames; this host gate does not modify it.
- Linux J413 DTS `067c5c24cef23d913b67eaaf71ae67e7169a6620`, lines 45–53:
  `apple,hokkaido`; antenna and MAC there are placeholders.
- m1n1 `cf37927d6bf47c502136e7d2c9e61f946b0b8745`, `src/kboot.c` lines 1015–1052:
  actual ADT antenna and whole per-machine calibration transfer.
- Pinned brcmfmac `of.c` lines 83–97 reads board, antenna and `brcm,cal-blob`.
  `firmware.c` lines 380–448 strips template MAC, inserts platform MAC, converts
  NVRAM to NUL-separated entries, pads and appends a length token. Those device
  blob operations still need a separate checked implementation.
- Pinned brcmfmac `common.c` lines 270–285 sends calibration separately using
  `calload`/`calload_status`; CLM and Txcap likewise need their own acknowledged
  firmware protocol operations. None are sent by this tool.

This admission does not establish signature validation, radio/channel policy,
firmware execution, CLM/Txcap/calibration acknowledgement, PCIe translation,
interrupt delivery, DMA safety or a bounded normal stop. Native PCIe DART,
MSI/RID ownership and whole Wi-Fi/Bluetooth group stop/custody must be admitted
before any BME or device DMA. No RF is authorized by candidate selection.
