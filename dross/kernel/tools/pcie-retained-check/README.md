# PCIe retained-mapping qualification

`cargo test` in this directory runs every host test: the pinned J413 tree is fixtures/t8112-j413.dtb (sha256
b1ad35f2...), and .cargo/config.toml runs the tests on one thread, because they share the kernel's process-wide
DART group registry and a PCIe reservation is permanent. Running them in parallel, or without the tree, fails 62
of them for those reasons alone.

Run qualify.py with a fresh task directory under this checkout's
`target/apple-m2/pcie-retained-check`, a primary results directory, the pinned
bootstrap DTB, and a qualified same-checkout AArch64 init ELF. It runs the
actual core/config/owner/Account/bootstrap sources, extracts the exact Process
publication method, and records all commands and source identities. Native MMIO
is replaced by a CPU backend. The hosted bootstrap uses ordinary RAM channel
and resource doubles; it does not register a hardware group.

The68 host tests include complete256-slot inventory, malformed status/graph
and capability rejection, PA/aperture/table walks, actual Account retention,
post-PTE error, owner death/close/fault, and reentrant close at the operation's
last success. Twelve generated negative controls must fail independently when
post-unlock repair or pre-publication backing custody is removed, or when a generated candidate masks raw root PCI status. The diagnostic matrix executes actual immutable365 source and compares admission, control stores and Account custody across15 cases; the two self-generated status cases intentionally change admission. An exact read/clock comparison for the successful zero-mask case removes only the initial discovery pass and guarded ERROR_MASK reads. AArch64,
x86 and RISC-V kernel checks use task-owned caches; RISC-V builds its own real
init. No guest, hardware, new opcode, runtime selector or timing claim is used.

After review consumers finish, delete the task Cargo directories, generated
control source and init ELF. Retain primary logs/receipts and source in Git.

Rejected owner calls and reporters also run while their same-context Engine Gate is held. try_lock returns explicit unavailable evidence; a generated blocking-report control fails within500ms without hanging qualification.

The initial-discovery successor runs one bounded256-ID sweep before the first
Snapshot, in its existing Access/deadline. Full raw root-first manifests stay
unchanged. The old actual49-style injected status case still fails in immutable
365 code, while one initial sweep passes; later clear/toggle must remain Busy
with exact cached before/after values even if subsequent probes reassert it.
Per-manifest priming and budget renewal are rejected by generated controls.
The cost fixture counts7936 additional model MMIO reads and15872 clock calls;
its host CPU durations do not estimate native bus latency.
The fault successor couples actual owner/policy/fault/AIC modules over the same register model. It covers pre-owner event, each initial commit boundary, post-PTE failure, exact Account retention, owner loss, aliased ACK and immutable first evidence. Removed commit poison and ACK live checks must fail. IRQ flags are a host model; AArch64 assembly is typechecked, not executed by this cohort.

A CPU-unwind fixture requires the in-progress first prefix to be in preallocated custody before the next read. A generated late-publication control loses that prefix and must fail; native abort recovery/export is not inferred.

ERROR_MASK0x104 must be exactly zero in every guarded Snapshot before initial publication, and independently during final fault qualification before782 can arm. A quiet modeled AIC does not bypass this check. Every single mask bit plus mixed masks rejects without clearing the register. Coupled initial-mask cases require zero control stores and zero retained charge; a mask introduced only at final qualification permits the already completed seven install stores and two containment stores, retains their backing, and never arms782. Separate generated controls removing either guard must fail those distinct assertions. No native delivery or timing claim follows from these CPU tests.
