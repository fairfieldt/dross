# Platform collection check

This fixture tests the production `init/src/platform.rs` and a real newly
built init in an AArch64 CPU guest. It creates only ordinary RAM and Channel
objects. No MMIO, interrupt, DMA, firmware, storage or physical power authority
is supplied to the tested init or its witness.

The positive child receives49 outer handles, including the collection, and32
inner handles. Both transfers obey the64-handle ABI. Expansion removes the
collection and leaves80 local handles. The collection endpoint has exactly
READ|WAIT|TRANSFER (`0x91`), matching the kernel; no WRITE or DUPLICATE is
needed. A native witness checks every forwarded inner grant's actual type,
rights and content, read-only/nonmappable denial, permitted ordinary RAM
writes, a final outer module and values from both envelopes. The serial log
also records the actual tested init's80 startup names.

Direct calls to the same production expansion function run in the still-live
fixture. Bad version, duplicate names, parent collisions, recursion and
attachment-count mismatches must close every rejected attachment before that
caller exits. Original parent entries remain intact and no child is partially
published. A no-DUP child keeps its ceiling after transfer. A native65-handle
write is rejected while all sender handles remain usable, confirming that
local expansion does not widen the message limit.

Separate actual init children reject duplicate/version/recursive/parent-name
collisions and duplicate outer collections. Channel witnesses prove attachment
closure, including a queued grandchild of a refused nested collection. Those
five expected user-process panic exits are recorded; kernel or fixture panic
is a failure. Duplicate outer collections remain caller-owned when expansion
refuses before reading either one; actual init exit must close their queues.

Every tested init receives a fake `resource/system` that is a Channel, and
`hypervisor 1`. Its final SYSTEM_EXIT cannot pass the kernel's System-resource
check. The ordinary process exit then reports to the parent, which checks and
joins it. No forced termination is needed on success. This is a CPU transport
and process-lifetime test, not a physical shutdown or owner-quiescence proof.

```sh
python3 dross/user/init/tools/platform-check/check.py \
  --base dross/target/apple-m2-desktop \
  --work target/apple-platform-collection \
  --evidence <primary-results-directory>
```

Or, with no desktop build at hand, `--build` in place of `--base` builds an ordinary `audit-test` kernel around the
new init (no SDK):

```sh
python3 dross/user/init/tools/platform-check/check.py --build \
  --work target/platform-check --evidence <primary-results-directory>
```

It also checks a collection with more grants than one message carries: 100 grants as a description with 64 and a
continuation message with 36 (kernel `devices.rs` `collection`; init counts the description's `@NAME` lines), and one
naming 100 that delivers 64, which init refuses with every attachment closed.

With `--base`, the qualifier imports hash-verified existing kernel/base-init artifacts from
the same checkout, and builds only new init and the tool. It does not rebuild
the kernel or SDK. Evidence retains exact input/source hashes, commands and
all logs. The T8112 kernel grouping branch itself is source-reviewed here;
the CPU guest has a synthetic collection and does not execute that physical
platform branch. Root separately qualifies the combined kernel and native
hardware startup. Delete task-owned build/images after the final consumer;
retain primary evidence.

`check-transfer.py` builds the current production init, an ordinary `audit-test`
kernel, and inert channel witnesses. It runs the existing collection checks and
one-shot routing on one and four CPUs. The descriptor has exactly
READ|WAIT|TRANSFER; WRITE and DUPLICATE remain denied. The test exercises a real
reused numeric slot, second-handoff refusal, preparation/send/native-spawn/Linux-spawn
failure cleanup while init is still alive, and ordinary module and retained
service routing. Tested child inits hold only a fake System Channel.

Reserved System and I/O-port slots are refused by raw identity, including
alternate bootstrap names. A native witness checks actual System authority
after numeric-slot reuse; the production init must then finish through its
original cached System resource. I/O-slot identity checks use inert Channels.
An actual broker child receives the same executable capability that init borrowed
to launch it, proving that the broker's independent image duplicate precedes transfer.

The immutable c6c init, immutable4800 without pinned-slot protection, and a
mutation retaining raw aliases must fail the native test. Alias and pinned-guard
mutations must also fail host assertions. No audio, syscall118,
device, or physical owner operation is used.

```sh
python3 -B dross/user/init/tools/platform-check/check-transfer.py \
  --work target/init-bootstrap-transfer/qualified \
  --evidence <primary-results-directory>
```
