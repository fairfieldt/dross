# C1MSX unused LAN at S3

`results/vaio-acpi-20261213/s3-{kmsg,check}-4.log` shows 00:0b.0
`10ec:8139`, Ethernet class, BAR0 I/O `2400+100`, Command `0007`,
unopened and without a driver participant. The jack is on the absent
replicator; Dross uses USB Ethernet. **None of that proves DMA idle.**
No chip register readings are present in those logs.

On the PC with an S3 coordinator, pcid inspects the unused chip **before
servicing clients**. It checks the enumerated and live identity (Crusoe /
M1533, 00:0b.0 `10ec:8139` rev 10, type 0, Sony `104d:80ec`), port BAR,
existing decode and D0. The subsystem and PCI revision are from the
machine's XP inventory in `vaio/HARDWARE.md`. The read-only TCR silicon
version must identify the classic RTL8139C. This is not an 8139C+
descriptor-ring driver. Unknown variants, inaccessible registers, denied
ports, unexpected Command or an owner are refusals.

The evidence, with offsets in hex:

* At both ends of the sample, Command (`37`, byte) must read `01`: no
  reset, inactive Tx and Rx state machines, receive buffer empty.
* The receive buffer base (`30`, dword) and current buffer address (`3a`,
  word) must be zero, and interrupt mask (`3c`, word) must be zero. No
  interrupt status read or acknowledgement.
* Each of the four Tx status dwords (`10`–`1c`) must have **only** OWN
  (bit 13) set: host owns it; no byte count/request or recorded Tx
  status. Each Tx start address (`20`–`2c`) must be zero. These pointer
  checks deliberately reject even stale programmed addresses rather
  than infer who left them. Zero addresses alone never prove idle.

Only with those observations and stable configuration does pcid write
Command `0007` → `0003` (16 bits, followed by readback). It does not reset
a potentially active engine, acknowledge interrupts, discard buffers,
reenable BME, change BARs, or program power/wake settings. The only
persistent change is withdrawing unused permission. No write is needed
from `0003`. CHECK/PARK/CANCEL/WAKE **only verify**; they require `0003`
and repeat the register proof. Re-enablement or ambiguous evidence is a
barrier failure, not an invitation to redo the startup write. The normal
pcid scan and the kernel's entry/early wake BME checks still apply.

Sources verified against the register tables and code:

* Realtek [RTL8139C(L) datasheet rev 1.4, 2002-01-10](https://www.alphacron.de/download/hardware/RTL8139_14.pdf),
  register map §6 (pp. 10–11), TSD byte count/default OWN and DMA completion §6.2,
  CR state-machine readback and BUFE §6.4, IMR §6.5, TCR version §6.7,
  PM capability §6.11 and PCI configuration §8. PDF SHA-256:
  `a4890fe58731654b1f562425d81edec024e4a0b6637768ee8bf073e16fd67cb0`.
* Linux [v6.12 `8139too.c`](https://github.com/torvalds/linux/blob/v6.12/drivers/net/ethernet/realtek/8139too.c),
  `rtl_chip_info` and `HW_REVID_MASK` distinguish revisions using TCR
  bits 30:26 and 23:22. `rtl8139_init_one` rejects PCI rev >= 0x20
  (use `8139cp`). `rtl8139_suspend` stops and masks a chip **Linux
  owns**; it is not evidence that a BIOS-left engine is idle.

First target validation: retain the startup `RTL TCR=... DMA sample`
and any `unused NIC ...` refusal in kmsg; confirm subsequent CHECK/PARK
and kernel results independently. Host fixtures test refusal and write
ordering, not real chip state, SMM behaviour, or retention.
