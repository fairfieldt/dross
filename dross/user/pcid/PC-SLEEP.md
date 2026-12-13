# PC S3 barrier (Sony C1MSX / vaio-vm)

`channel s3-pci` gives powerd one end (`@s3-pci=s3/pci`), and init gives
the other to the PC configuration-port broker as `s3-owner`. This is a
private VSP1 participant, not a PCI client request. Without the channel
the normal PC dispatch/restart path needs no power coordinator.

Before serving clients pcid may relinquish the [unused Sony LAN's BME](RTL8139-SLEEP.md)
only after proving the device's engines and buffer registers unused. This is
not a CHECK/PARK BME exemption.

* CHECK is read-only. An open function must belong to a line wired to an
  `s3-owner`; no unowned bus master may be enabled. A configured, empty
  Ricoh CardBus bus range (at most 8 buses) is supported; a card or an
  unknown bridge/router is not. Only the flat M1533 and PIIX3 PC hosts
  are covered.
* PARK comes **after** the driver barriers. Owners must stop their DMA
  engines, mask/settle local interrupt sources and retain buffers and
  wired IRQ handles. A BME readback alone does not prove an engine idle.
  pcid rescans every enumerated function and requires BME off on all of
  them, including unopened devices and bridges. It doesn't clear BME on
  behalf of a missing owner. The kernel must repeat the check at entry
  and early wake and restore the PIC and ELCR.
* While parked pcid rejects driver opens, config/IRQ/BAR operations and
  restart release. Firmware reads continue; the only firmware config
  write admitted is the M7101 GP14 field used by Sony `_PTS(3)` (byte
  0x8a on 00:11.0, only bits 1:0 may change).
* CANCEL/WAKE precedes the drivers. Identity, BAR/ROM, pin, open endpoint
  D0 and all BMEs must still be valid before repair. pcid restores GP14
  bits 1:0, the M1533 `_PRT` router bytes 0x48–4b and low nibble of 0x74
  (PIIX3 PIRQA–D in the VM), Interrupt Line and parked Command
  decode/INTx bits as needed, with readback. It never writes 0x79,
  touches status with a dword Command write, reassigns BARs, or enables
  BME. The Sony requires retained mappings. On an actual i440FX/PIIX3
  wake, QEMU resets Command (including SERR enable), BARs and disabled
  expansion ROM addresses. With Command zero and matching identity and
  type bits, pcid can put unassigned 32-bit BARs/disabled ROMs back at
  the **same** parked addresses. All functions are validated first;
  the entire mapping set is read back before any decode is enabled.
  Changed nonzero assignments, type/identity changes, a changed BAR
  with decode active, or a failed readback keep PCI parked. CANCEL
  does not use the reset repair. After success, restart/release works
  normally.

A refusal logs `pcid: S3 <phase>: <BDF>: <reason>`. Diagnose an unexpected
master with its owner; don't whitelist a BDF or blindly clear the bit.
For the physical Sony's `10b9:1533` ISA bridge and `Command=000f`, see
[the ALi legacy DMA refusal and evidence](ALI-ISA-S3.md).
The `pc_sleep` library tests use synthetic configuration space. They do
not establish actual engine drain, device retention or firmware wake.

In the ordinary Voyage `vaio-vm`, `030b21f7a` passed `sleep-check`,
`sleep-park`, then two consecutive `initctl sleep` cycles. Each had a
kernel ENTER receipt `Ok(3)`, PCI and every later owner Done, and
`Resumed`. After wake a new SSH connection read the saved file; the
1280×600 desktop remained visible. Serial, guest process lists and screen
captures: `results/vaio-s3-pci-20261213/`. Not a Sony hardware result.
