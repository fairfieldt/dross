# Sony VAIO CMS archaeology evidence

This directory preserves the hardware captures, controller receipts, reports,
and logs behind the TM5800 CMS recovery and first controlled flash write.

The decisive write trial is in `authorized-writer-trial-20261215/`. Its
`result.json` records `status=pass` and `safe_to_release=true`; the modified
normal CMS booted, and the resident guardian restored exact stock. The six
`transmeta-flash-bank*-run*.bin` files are the repeated lower-flash captures,
and `transmeta-system-rom-20261213.bin` is the captured Phoenix BIOS bank.

These files are unique experimental evidence, not build output. Rebuildable
images and executables were retired; their receipts and logs remain here.
`SHA256SUMS` verifies every other file in this directory.
