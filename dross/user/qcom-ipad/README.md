# qcom-ipad: the phones' IPA owner

An init `service` that owns SDM845's IP Accelerator for the cellular data path. It
takes the platform's IPA grants, loads the pinned `ipa_fws` through PAS15, sets the
IPA and GSI up (`qcom_ipa`, which follows Linux's `ipa_probe`/`ipa_config`/`ipa_setup`
order), tells the modem service the shared-memory base (`IPA1`), waits for that
service's `UP01`, and then carries IP packets: OIPL v1 from the network side becomes
QMAP-framed uplink traffic, and the modem's aggregations come back as OIPL packets.
One mux (1), one bearer, IPv4, MTU 1500.

## Init line

The grants are the platform's own names (`platform/aarch64/qcom_ipa.rs`):

```
service qcom-ipad @ipa-init=ipa-init @ip-link=ip-link \
    @resource/qcom-ipa-power=power @resource/qcom-ipa-regs=regs @resource/qcom-ipa-gsi=gsi \
    @resource/qcom-ipa-shared=shared @resource/qcom-ipa-dma=dma \
    @resource/qcom-ipa-irq-311=ipairq @resource/qcom-ipa-irq-432=gsiirq \
    @resource/qcom-ipa-firmware=firmware @ipa-fws=firmware-image
```

- `ipa-init`: the bidirectional channel to the modem service. This side sends `IPA1`
  and the shared-memory base and waits for `UP01` (bounded at 65 s).
- `ip-link`: the OIPL v1 channel to the network side (cellcheck in the data image).
- `ipa-fws`: the image's pinned `ipa_fws.elf` as an immutable read-only memory.
- The bases, sizes, interrupt ids and DMA group come from the grant description the
  kernel writes (`qcom-ipa-regs-base`, …, `qcom-ipa-dma-group`, `qcom-ipa-irq-311`),
  so a tree that maps the same registers elsewhere needs no change here. The DMA
  group is an opaque tag for the bank the platform registered, not a stream id: it
  is passed to the kernel unchanged, and the kernel authenticates the exact master.

There is no IMEM grant to name: the kernel maps the IPA's identity regions itself
(`IPA_MEMORY`, syscall 165) in the service's domain — IMEM always and SMEM item 497
when the boot has it, allocating the item if it is absent. The call is all-or-nothing
and its failure is sticky for the boot, so the service makes it before touching a
register and ends the run if it is refused: with no identity mapping the IPA cannot
reach the modem's own tables, and a half-usable device would only produce misleading
data.

## What it does and does not do

- Holds the IPA power lease (profile 9) for the run; never writes a clock, bus vote
  or SMMU register.
- Loads the firmware once (PAS15); any failure stops before a register is touched.
- Owns the packet path only: the modem service owns QMI, the data call, the IPA QMI
  handshake and `UP01`; the network side owns addresses, routes and DNS.
- Watches the modem service for as long as the bearer is up. It is expected to be
  silent after `UP01`, so a closed channel, attachments or any message ends the
  bearer: the link is taken down and the run exits nonzero for a fresh start.
- Delivers a received packet only when its hardware completion names the transfer
  element this driver posted, its length fits the buffer that element points at, and
  the buffer was posted under the current link generation. A completion that names no
  transfer of ours quarantines the device: no buffer the hardware might still hold is
  recycled, the link is taken down and the run ends.
- On a stop: OIPL `Link` down, every channel stopped and deallocated, the IPA memory
  canaries verified, then exit. The next build takes the same grants and sets up from
  scratch; the domain's DMA mappings stay with the kernel, and `IPA_MEMORY` is per
  boot, so a restart reuses them.
- Failures are reported and end the run rather than retried: a wrong grant, a refused
  firmware, a GSI that is not enabled, a shared-memory base whose layout does not fit,
  or a modem service that never answers `UP01` all print one line and exit nonzero,
  so init's restart path decides what happens next.
