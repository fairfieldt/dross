# CONTROL and CLKMUX source limits

This note corrects an overly strong reading of the earlier source proposal's
“clock-off tail” wording. Preserve that proposal/freeze as history; describe
the exact operations as legacy deinit-tail stores. No new operation or hardware
claim follows from this note.

The reference is upstream v6.11 commit
98f7e32f20d28ec452afb208f9cffc08448a2652. Exact Valve source equivalence has not
been established. Captured Stock bound the legacy snd_pci_acp5x driver.

The [legacy PCI driver](https://github.com/torvalds/linux/blob/98f7e32f20d28ec452afb208f9cffc08448a2652/sound/soc/amd/vangogh/pci-acp5x.c)
does power_on, CONTROL1, assert/release reset, CLKMUX3 and external IRQ-enable1
on init. Its suspend calls deinit: mask/clear external IRQs, assert/release
reset, CLKMUX0 then CONTROL0. It does not read back those final two values or
define a clock/engine-idle acknowledgement. Resume calls init again, reading
PGFSM before writing CONTROL1 and reset. That ordering is not a promise that
arbitrary functional registers remain accessible immediately after CONTROL0.

The exact [Vangogh offset header](https://github.com/torvalds/linux/blob/98f7e32f20d28ec452afb208f9cffc08448a2652/sound/soc/amd/vangogh/vg_chip_offset_byte.h)
names internal ACP_CONTROL01241004 and ACP_CLKMUX_SEL0124142c. The legacy
accessor subtracts01240000: BAR offsets1004 and142c. Names and init/deinit
literals establish a driver convention, not a complete register bit/access
contract. CONTROL0 is a legacy disable/deinit store; reading0 does not certify
idle engines, a held reset, posted-store completion or future BAR readability.

The [SOF common header](https://github.com/torvalds/linux/blob/98f7e32f20d28ec452afb208f9cffc08448a2652/sound/soc/sof/amd/acp.h)
has enum clock_source:96M=0,48M=1,24M=2,ACLK=3,MCLK=4. The common acp_reset
writes ACLK only when the chip descriptor's acp_clkmux_sel is nonzero. Its
offset header defines ACP5X_CLKMUX_SEL142c, but the pinned
[Vangogh descriptor](https://github.com/torvalds/linux/blob/98f7e32f20d28ec452afb208f9cffc08448a2652/sound/soc/sof/amd/pci-vangogh.c)
sets descriptor rev5 and ACP5X_PGFSM_BASE while omitting acp_clkmux_sel.
Consequently that conditional common clock write is not selected by this
descriptor. The generic enum is supporting context, not proof that Vangogh's
raw0 specifically means96MHz. It does show why selecting0 must not be casually
equated with gating a clock; this source graph supplies no such guarantee.

No applicable complete CONTROL0/CLKMUX0 readback/disable/accessibility contract
was found in these pinned legacy/SOF paths. The present fixture therefore
qualifies only the exact sampled legacy context CONTROL1/CLKMUX3/released0.
CONTROL0 and CLKMUX0 are explicit Partial values. A skipped CLKMUX or reset
read is absent, not inferred0. No clock/reset enable is attempted to make the
sample qualify. Further meaning requires separate source/hardware review.

Relevant cached inputs are hash-referenced in the review manifest: the pinned
legacy source from linux-s3-reference-110-1, pinned headers/common SOF sources
from acp5x-retained-owner-audit-1 and the newly cached exact Vangogh descriptor.
Native135's raw PGFSM0 remains a power-FSM sample only.
