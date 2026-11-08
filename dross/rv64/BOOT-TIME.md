# Boot wall time

The reusable `boot-epoch` module records packaging time. It is a compatibility
fallback, not a clock that advances between boots. Reusing it can give newly
saved files timestamps older than files retained from an earlier boot.

`run-unmatched.py` supplies current host UTC seconds immediately before
`booti`, after all uploads. It writes and reads back the big-endian u64
`/chosen/dross,boot-epoch` property in the RAM DTB. No persistent environment,
firmware or media is changed. The kernel prefers that property over the bundle
module, rejects malformed/overflowing values, and reports the selected epoch
and source in the boot log. This is host-supplied approximate boot time, not an
independently synchronized RTC.

The interactive AArch64 desktop launcher asks QEMU to generate its exact DTB
without executing a guest, adds the same property and boots with that private
tree. Firmware RNG data stays in the private temporary directory and is neither
printed nor archived. The bundle, application binaries and data disk are not
rewritten for this metadata.

Other launchers retain the compatibility fallback until they supply the
property. The clock correction does not establish why a particular analyzer
diagnostic was missing or stale.
