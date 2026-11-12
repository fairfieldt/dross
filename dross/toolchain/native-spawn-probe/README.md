# Native supervised ELF launch probe

This CPU-only probe exercises the real kernel ELF constructor without a Unix
server, filesystem, alternate loader or SDK C runtime. The small ELF files are
test fixtures containing architecture-native exit instructions.

It checks rejected ABI versions/sizes/reserved words, invalid CPU/name/handle
arguments, malformed ELF and endpoint/image/bootstrap/account rights. Repeated
checks reject bootstrap aliases of borrowed image/account/endpoint roles while
the legacy constructor retains its existing alias behavior. Repeated
budget failures preserve the caller's bootstrap and endpoint, release child
backing, and leave no kernel endpoint holder. Eight successful native launches
move bootstrap, exit 42, and drain their accounts after all status handles close.
The legacy `SPAWN` path is checked with the same fixture.

A separate fixture faults on its first instruction. After closing the caller's
sender, the sole receiver must receive the kernel's fault with the child's
identity. The one-shot reply then terminates the child and its account drains.
This checks endpoint installation before first-thread publication.

Build in a private Cargo target directory with the native user linker script,
then use `../test-vm.py --program ... --marker 'native-spawn: PASS' --out ...`.
Retain commands and results under `results/servo/native-spawn-*`. This probe
establishes constructor semantics; stopped-fault recovery and engine callbacks
are covered by the separate native fault probes.
