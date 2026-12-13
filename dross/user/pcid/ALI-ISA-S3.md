# Why the ALi ISA bridge stops Sony S3

The physical CHECK (`results/vaio-acpi-20261213/s3-{check,kmsg}-4.log`)
found `00:07.0`, `10b9:1533`, class `060100`, Command `000f`, unopened.
This is not like the Crusoe host bridge: the ISA bridge can **originate
PCI memory cycles** for devices behind it. Neither a successful CHECK
from the PCI audio/IDE/USB owners nor the absence of an ISA driver
accounts for those requests.

* ALi's [M1533 Preliminary Datasheet, v1.56, November 1998][m1533],
  §4.1.1, lists Command (05h–04h) as RO, default `000fh`, with bit 2
  “always '1'”. This explains the observed value without an OS having
  enabled BME. It isn't a reason to ignore the bit or try to clear it:
  the same section describes a Command lock at `5fh[3]`. Do not unlock
  or write Command to test these descriptions. The VAIO's reported ID
  does not uniquely identify the southbridge implementation.
* For the **M1533**, §4.2.1 and §4.3 (pp. 114, 138–139) document two
  82C37-compatible controllers, status at `0008h`/`00d0h`, master clear
  at `000dh`/`00dah`, and read/write all-mask at `000fh`/`00deh`.
  There is also distributed DMA (§3.7; §4.1.1 indices `45h`, `71h`).
  Sony's own `\_SB.PCI0.ISA.DMAC._CRS` (decompiled DSDT in
  `results/vaio-c1msx-acpi-iasl/vaio/dsdt.dsl`) declares `PNP0200`,
  I/O `00–0f`, `81–8f`, `c0–df`, and cascade channel 4. These are
  resource declarations, not evidence that no channel is active.
* Intel's [8237A datasheet 231466-005][8237], pp. 5–9: a block service
  can continue after the initial DREQ until TC or external EOP. The
  software Request register is **non-maskable**. Reading Status clears
  the TC bits; zero pending requests is not a block-completion fence.
  Master Clear enters Idle and sets all mask bits, but is a **reset**,
  not a non-destructive drain of an arbitrary client. There is no basis
  for a CHECK that reads Status, writes either master clear, or accepts
  two mask nibbles of `f` (which would also match failed `ff` reads).
* The [hardware inventory](../../vaio/HARDWARE.md) identifies the
  M1535+ family from sibling evidence. ALi's [M1535+ product brief
  1535PBp1][m1535], p. 2, lists seven programmable channels, distributed
  DMA, a PC/PCI DMA interface and an LPC 1.0 host. It doesn't say how to
  exclude pending/renewed transactions on this board. The M1533 document
  is **not** an M1535+ register manual. [Linux's M1535+ initializer for
  NEC-CMBVR4133][nec] sets DMA channel selection during board setup; it
  is not a suspend protocol or safe configuration recipe for a VAIO.

**Decision:** refuse; no ISA or PCI writes, and no kernel BME exception.
An accepting policy needs a part- and board-specific account of which
request paths are wired/enabled (including distributed/PC/PCI and
possible LPC requests), how outstanding transfers finish, and who keeps
each path stopped across firmware. It needs ownership of programming
interfaces and a kernel-verifiable condition at final entry **and before
releasing the arbiter on wake**. Crusoe `ARB_DIS` can withhold grants but
doesn't retire a southbridge request. An M1533 config unlock or a write
overlapping `79h` is not part of any proposed investigation.

[m1533]: https://theretroweb.com/chip/documentation/1533ds156-644fcae05e871456058266.pdf
[m1535]: https://theretroweb.com/chip/documentation/1535pbp1-6a654e383bd2e928943455-6a665ecd63462341520373.pdf
[8237]: https://pdos.csail.mit.edu/6.828/2018/readings/hardware/8237A.pdf
[nec]: https://github.com/torvalds/linux/blob/v2.6.14/arch/mips/vr41xx/nec-cmbvr4133/m1535plus.c
