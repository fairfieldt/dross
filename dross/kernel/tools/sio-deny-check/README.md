# SID2 deny source qualification

Run check.py with fresh --work inside the projection's target/, persistent
--evidence under the primary results/, --dtb pinned to b1ad35f2…d2577 and
--linux-dart pinned to cf88b2f1…4c23e1. No download or physical access occurs.

It runs18 core tests and18 wrapper tests, thirteen actual-source rejected controls,
the existing RO grant tests, an A64 no_std core check and A64/x86/RV kernel checks
with freshly built real init ELFs. build.rs extracts the exact Process dying,
last-thread and close/syscall handler bodies from the proposal, rather than
reimplementing their logic. Resource, HandleTable, Account, admission, controller,
bootstrap and native adapter are actual source. Host services, process fields,
IPC channels, CPU identity and copy_out are ordinary RAM doubles. The actual
native register path maps ordinary RAM and raises a masked hardware level before owner
publication. It never maps a physical page or executes a real SVC/AIC event.
The native factory and full hook/dispatcher paths are cross-typechecked.

The host-only SIO_DENY_CONTROL_SOURCE input selects generated source controls;
it is used only by this test build script and is not a kernel option. Each control
must build and fail its intended assertion. Inputs, commands, logs and changes
are recorded. Preserve all primary logs. Delete consumed Cargo/init/control
outputs after the last consumer; retain the one source projection until root
finishes adoption, then reproduce it from the proposal commit.

The coupled native tests use the actual AICv2 fixed source view and native
adapter over RAM. Only volatile I/O primitives are wrapped to inject levels
at exact actions; AIC event availability is modeled with masks, not delivered
by a real controller. They cover both sides of all native raw actions, faults
after the final audit FAR/TTBR reads, preclaim faults and query after completion.
The bootstrap regression executes actual mtp_resources and register_asc on the
pinned DT with MTP iommus changed to SIO phandle/SID2, then checks preexisting and
later aperture/IRQ conflicts. Two additional rejected controls reproduce the
review findings by removing observation and admission respectively.

Inherited ERROR_MASK bits are tested independently and with modeled DART-mask
suppression of AIC delivery. Every nonzero bit and all-bits-set refuse before
any attempted or actual store; rejected controls remove only that prerequisite.
