# SD-controller configuration oracle

`deck-sd-steamos70.bin` is the 4096-byte PCI configuration dump of the Deck's
02:00.0 O2Micro1217:8621/rev01 from
`results/deck-20261104/boot70/steamos-pci-and-recovery.txt`.
It is a SteamOS configuration oracle, not native suspend acceptance.

The regression fixture changes only PCI command/MSI closure to match native
deck-park's independently observed stopped state, supplies a synthetic parent
for topology/L1SS pairing, and runs the actual retained-power state machine.
It checks the standard capability chain and fixed default VC0 layout, then
checks that restore/thaw never write the virtual-channel range or enable DMA.
The binary has no driver source or DMA buffer contents.
