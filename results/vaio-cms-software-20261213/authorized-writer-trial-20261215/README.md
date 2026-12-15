# Authorized VAIO CMS writer trial

This directory preserves the first controlled nonvolatile CMS write on the
Sony VAIO PCG-C1MSX. The trial completed successfully on 2026-12-15 UTC.

- Source: `13fbb78a3b6def86f7f04f65f3712ca3fb57ac64`
- Writer boot image:
  `917ccae4d09e270ea62c353725cf7d8c53806c0feaa8b7fb747c1661061e13ce`
- Resident guardian:
  `4fb15367752aac6fdb0a4302ecf228491aea81507460574dfca97ceee552bcd9`
- Stock full CMS:
  `fdc5fb2b1a8dc5de42c85b85b09df8b59558b883e40fb87e1a758ed4ebac489e`
- Candidate full CMS:
  `f1af4663df84cb1a746b6d7df0946dddad3c6571e79a59d726e05632eb2c7d8d`
- Candidate bank 1:
  `aa415eab12f51dc86a8fc6fdfe33a1cb53fdf8be1b5e7bfcbbfd55fbbd06f2f4`
- Candidate sector `0x0c`:
  `f47e009b606251ea3a61b5f4570b0307afcdee2827bab6803252d3d1bacc1270`

The candidate changed only the 24-byte normal-CMS version field. Complete
readback matched the planned bank and sector. The altered normal CMS booted the
Dross desktop. The unconfirmed boot slot then returned to the resident
guardian, which restored exact stock and verified the complete normal CMS
twice. Recovery CMS, boot/OEM data, BIOS, and the mode-bit EEPROM were not
changed. A1 ended at `0x06`; no trial or rollback remains pending.

`result.json` is the controller's final result. `writer-report.txt` and
`writer-report-reread.txt` are byte-identical; both hash to
`4521e29af29a54712e3dddcdef776384377616639ccaaf14422e54791f2bcfdf`.
`resident-guardian-report.txt` hashes to
`0840b544fdbf9e57a33dd68036ad3fb713333179eec8ac9517423de669d7f74b`.
The one-use receipt in `authorization.json` is
`completed-stock-restored` and cannot be replayed by the controller.
