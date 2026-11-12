# Qualcomm RMTFS CPU model

This isolated `no_std` crate implements the source-qualified RMTFS messages
1–4 and RFSA GET_BUFF_ADDR (service 28, message 0x23). It has no transport,
kernel registration, physical allocation, secure call, NV reader or provider.
No service is advertised by this crate.

`SOURCE.json` pins the actual linux-msm daemon/codec and matching OnePlus R11
shared-memory/RFSA sources. `wire` parses strict envelopes. `plan` checks
absolute 32-bit interior addresses, sector ranges, at most 255 IOVECs and at
most 2 MiB per operation. Geometry is not an ownership receipt.

`image` owns four synthetic baselines and zero-filled, bounded RAM overlays.
Writes affect only those overlays. Unwritten holes and reads beyond the
baseline return zeros within the 16 MiB image limit. It preserves source
vector order, including overlap. Source shadow writes ending at 16 MiB are
rejected. No media write, persistence or force-sync durability is implied.

`model` fixes one peer and gives each model a unique private identity. Ten
monotonic caller IDs never recycle; a close retires the caller while retaining
its path's volatile image. Prepare validates and stages the whole operation.
Commit makes all RAM effects before exposing the reply. The later `sent`
transition models an adapter's final-fragment receipt, not a remote QMI ACK.
Failed or abandoned publication can be quarantined permanently.

The finite model retains only the last completed request and its read bytes,
permits four correlated reply publications, and remembers all 65,536 transaction
IDs to refuse retired requests. It deliberately refuses transaction reuse for
this modeled epoch. These are bounded host custody rules, not claims about the
legacy daemon's ID allocator or a real firmware restart epoch. Future hardware
integration must review compatibility and retain actual process/MSS/power,
VMID, allocation, no-alias, startup and transport receipts independently.

Only `/boot/modem_fs1`, `/boot/modem_fs2`, `/boot/modem_fsg` and
`/boot/modem_fsc` are modeled. Unknown paths return the actual unavailable
OPEN reply. The OEM backup-path mapping remains unproven. Message 5 is not
implemented; the pinned daemon has an unsafe error-accessor path which is not
copied here.

Run the CPU tests and AArch64 check:

```
cargo test --locked --manifest-path driver/qcom-rmtfs/Cargo.toml --target-dir target/phone-wifi/rmtfs-pure-cargo
cargo check --locked --manifest-path driver/qcom-rmtfs/Cargo.toml --target aarch64-unknown-none-softfloat --target-dir target/phone-wifi/rmtfs-pure-cargo
```

Run actual-source comparisons using explicitly supplied pinned reference trees:

```
python3 driver/qcom-rmtfs/tools/check-source.py --reference target/phone-wifi/causal-reference --r11-reference target/phone-wifi/rmtfs-reference/oneplus --out target/phone-wifi/rmtfs-pure-source
```

The comparison executes unchanged RMTFS handler, read-only storage and buffer
primitive bodies, plus the R11 RFSA lookup/response and EI table bodies. It
compares fourteen requests/replies and RAM CRCs with Rust, including the maximum
255-vector packet. It substitutes synthetic RAM, monotonic caller IDs and
retained path images, sockets, list/lock and logging only. RFSA EI type/field
names and its result descriptor are adapted to the actual userspace QMI codec;
layout assertions check the common response fields. OPEN requests are assembled
from their documented TLV because the pinned generic encoder rejects its own
VAR_LEN_ARRAY string EI before encoding; the actual decoder still consumes
those requests. Other requests and replies use the actual codec/EI tables.
These tests do not exercise Linux allocation/free-on-close, a native mapping,
SCM ownership, a modem, a radio, or any real NV bytes.

The physical negative-service probe established only that the modem issued
Fs1 OPEN to service 14. Its early live-receipt Busy remains unresolved and is
not evidence that a functional RMTFS service alone will start WLAN. The RFSA
source path also does not establish a universal pre-OPEN dependency: that OPEN
arrived without an RFSA advertisement.

Hardware backing and bootstrap/sealing proposals remain under
`results/oneplus-6/port-20261111/wifi/` in the primary checkout. UFS power is
profile 1; profile 2 is GPU. A future bootstrap grant must be transferable
through spawn and consumed into a process-bound nontransferable issuer. The
current userspace disk layer provides no kernel-authenticated per-CDB receipt.
No such grant, sealing call, NV snapshot or protected-buffer factory is supplied
by this crate.

`metadata` additionally checks the exact native LUN5 typed inventory from
`ufs-nv-lun5-2/observations.json`: 4096-byte blocks, 8192 blocks, both validated
GPTs' entry count/CRC and usable bounds, raw disk GUID, and all five ordered
partition names/ranges/type GUIDs/unique GUIDs/attributes. Its four aliases
produce fixed spans only after the complete policy matches. Even the alignment
partition must match; OEM backup names are refused.

The committed JSON fixture is a typed transcription with its evidence hash.
It is not a raw GPT entry-array fixture: unprinted UTF-16 tails, reserved and
unused bytes are unknown. `check-metadata.py` checks the actual evidence hash,
all eleven independently printed GUID CRCs, all four Android by-name links,
the exact Android LUN5 device links and the pinned daemon's path map. It then
feeds that actual transcript into the Rust policy. `Validated` means a pure
policy match, not a media-read/provenance or kernel ownership receipt. A future
trusted source must still validate both raw GPT copies through the actual UFS
reader before presenting this typed metadata.
