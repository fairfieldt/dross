# Provenance

Everything in `src/` was written for Dross as a reimplementation of behaviour
observed in Linux v6.12's IPA driver, not copied from it. The reference files are
pinned by URL and SHA-256 in `SOURCE.json` and are downloaded by
`tools/check-source.py` into a task-owned `--target` directory; no Linux source is
kept in this repository.

- Reference: Linux v6.12 (`drivers/net/ipa`, `include/linux/if_rmnet.h`,
  `arch/arm64/boot/dts/qcom/sdm845.dtsi`).
- Linux is GPL-2.0-only, and this crate is GPL-2.0-only for that reason.
- The register tables are values, not expression: each name, offset, stride and
  field mask is checked against the C by the source checker.
- The sequences (setup order, endpoint programming order, command payload layouts)
  follow Linux's functions and cite the function and file in comments, so a reader
  can compare them.
- `dross/unix/ip-link` (`oscar-ip-link`, MIT) supplies the OIPL v1 codec; this crate
  depends on it rather than defining a second copy of the protocol.

This crate's plan inputs are `dross/phone/plans/cellular-modem-sim.md` (section 4.5
for the hardware facts, 6.6 for the data path's shape) and `dross/netstack3/IP-LINK.md`
for the link above it.
