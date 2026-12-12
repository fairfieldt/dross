uACPI is vendored from
https://github.com/uACPI/uACPI, commit
`c0edecef62bcac6ce3f783540099190bafadadda` (version 7.0.0).
Its MIT license is in `vendor/uacpi/LICENSE`.

The local `source/uacpi.c` and `source/opregion.c` patches reject partial
DSDT/SSDT loads and failed `_REG`, `_STA` or `_INI` execution. Upstream
tolerates these errors; dross cannot safely prepare sleep from an incomplete
firmware namespace or incomplete initialization. Firmware initialization errors
leave the loaded namespace intact so the host can clean up its EC owner before
resetting the interpreter.

The local `source/interpreter.c` patch makes `Match` see package elements that
an `Index` has reached. uACPI stores such an element as an internal PKG_INDEX
reference to itself, and its `Match` skipped every element that was not a bare
integer, so after any `DerefOf (Pkg [i])` a `Match` for that element returned
Ones. The Sony VAIO PCG-C1MSX's SPIC `_SRS` depends on it: once `_CRS` had
reported IRQ 11, `_SRS` for IRQ 11 wrote 0 to the EC's IRQ select (see
`tests/vaio_c1msx.rs`). Upstream master still has the check as of 2026-12-12.

The Rust adapter owns the host callbacks. It requires an explicit host mapping
policy, preserves IO access widths, queues AML work instead of executing it in
an IRQ handler, and leaves sleep entry to a platform that has implemented CPU,
device and watchdog suspend/resume. It does not treat an AML preparation call
as a completed system suspend.
