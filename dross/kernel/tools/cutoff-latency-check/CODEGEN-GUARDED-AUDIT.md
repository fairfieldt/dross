# Guarded urgent FIQ successor

Source: proposal/apple-m2-cutoff-guarded-20261111 at e6f6200ef71106c50fd8fc035f4c78c9f2e3315a, parent 6786a7fc46c73009935a6b6f296f6988c260efb5. The original proposal and its qualification remain frozen. All 1,305 final qualified source inputs match this successor's complete Git tree. The preceding original-code audit is archived at proposal/apple-m2-cutoff-codegen-audit-20261111, bde80dc7b44e8e5a2b20247770aa420f46b7625c.

## Change and scope

The original F windows admitted only the existing 288-byte exception-frame check, while the actual returning urgent chain needed 784 bytes. This successor reads current SP and this CPU's active kernel stack bounds without locks, while I/F remain masked. Every opening rejects invalid/overflowed bounds or less than 784 bytes remaining. Only F changes; I/D/A retain their saved values.

Memory read/write/copy_from now look up each page and prepare its pointers/slices with F masked. F opens only around the page's copy/fill and remasks before the next lookup. Gate contention opens only the fixed checkpoint and remasks before its next mutex attempt. AddressSpace::with_user never opens F across its callback: pager supply's Waiter::notify indirect call remains masked. A stack-rejected scope proceeds with F masked, and makes no deadline guarantee.

## Final source qualification

qualified-2/acceptance.json SHA256 c3d1150b4b4c4c3c56ecce3ea9143e80365b414e3bf610469ca19c4a6be710e3 binds 51 host tests, eight deliberate failing controls, the retained 42 cutoff model tests, a full A64-softfloat kernel build, strict four-CPU HVF rv-smoke including UART and settled IPC/accounting, and x86/RV checks. All 43 frozen deny/probe payloads are unchanged. SP/bounds, DAIF/sysregs/IRQ delivery and fixed effects are RAM adapters in the host tests; GIC/HVF does not execute Apple FIQ routing or GPIO. qualified-1 records the earlier source before a README/reference-comment correction; its loaded bytes are independently compared with the final build. No original passed qualification test was rerun.

The final normal ELF is bf76895c2ccd58fa52b9588af19676e37f62096e7431a5e7792f65d92ed54805. The source-matched final image is 037b3e5ade563c4be9c356088a05d7e65d832958b5a731448c790cc204faf5b3. Every actual PT_LOAD byte hash, address, flags and file/memory size matches the separate -Z emit-stack-sizes metadata build. The final comment correction changes local .llvm decimal label IDs/debug bytes only; final-pt-load-comparison.json and symbolic-disassembly-binding.json record byte comparison and identical instruction text after only those symbolic IDs are normalized. No code claim depends only on flags or normalized text.

## Generated returning urgent chain

The compiler inlines timer_irq/service_pending into the shared FIQ dispatcher in this build. Saved EL1h/I=1, FIQ kind and APPLE=true take a64_trap's early urgent=true tail branch after restoring its complete 208-byte transient frame. w19 retains urgent=true and the branch at dispatcher+0x16c skips the ordinary timer drain to +0x1cc. Existing timer/IPI acknowledgement, atomic barrier/deferred/reschedule publication and cutoff service remain the only admitted work.

| Deepest returning Low stack layer | Bytes |
| --- | ---: |
| Exception integer Frame | 288 |
| dispatch_fiq_inner | 96 |
| Gate::try_timer | 160 |
| Low::timer | 96 |
| Native::force_low | 80 |
| time::now_ns | 16 |
| __udivti3 | 48 |
| u128_div_rem leaf | 0 |
| Total below interrupted SP | 784 |

The explicit frame metadata and all included call edges independently derive this peak. The transient trap-entry peak is 288+208=496, not an additional live 208 bytes in the deepest chain. Compiled Protected timer/enter/cut branches are conservatively inventoried at a 752-byte peak; native construction still admits Mode::Low only. generic_timer::fired and barrier::acknowledge have 16-byte cold bounds-failure frames, with zero-frame valid returning paths. The full 14-body conservative helper inventory contains 1,742 instructions, zero FP/SIMD/SVE/FP-state access, zero undecoded instructions and no indirect branch/call. Ordinary scheduler and cold fatal exits are explicitly classified in audit.json.

## Every F-only opener and later descent

| Scope | F clear | F remask | Actual calls while F is open |
| --- | --- | --- | --- |
| Memory::read | 0xffffffff80238780 | 0xffffffff80238664 | memcpy or memset |
| Memory::write | 0xffffffff80238d7c | 0xffffffff80238d94 | memcpy |
| Memory::copy_from | 0xffffffff80239b28 | 0xffffffff80239b40 | memmove |
| Gate close wait | 0xffffffff80287fd4 | 0xffffffff80287fe0 | none |
| Gate claim wait | 0xffffffff80288428 | 0xffffffff80288434 | none |
| Gate request wait | 0xffffffff80288634 | 0xffffffff80288640 | none |
| Gate query wait | 0xffffffff80288d5c | 0xffffffff80288d68 | none |

All seven emitted DAIFClr #1 sites are covered. A source-specific CFG walk follows every branch from each clear to its DAIFSet #1 remask, rejects SP changes, unrecognized/indirect calls and escapes, and tracks Memory::read's callee-preserved RAII boolean. The four-body memcpy/memset/memmove/compiler-builtins memmove closure has no SP changes, FP/SIMD, indirect calls or callee-preserved-register use; memmove's only external edge is a zero-frame tail branch to its builtin body. No positive stack descent remains between the checked SP and remask. All actual callee/body listings, guard SP/bounds loads, overflow checks and limit+784 additions are retained in the audit receipts.

For each admitted interrupted instruction, R=SP-stack.limit is at least 784 and the returning Low chain leaves R-784 bytes. This handles already-live outer frames by measuring their actual residual rather than guessing their maximum depth. A nested syscall already retains its outer exception288 + outer a64_trap208 + actual live callees; adding urgent784 gives 1,280 fixed bytes before those callees. Stack allocation is 65,536 bytes, but that allocation size is not assumed available. Synchronous faults/panics are separate and not included in the returning guarantee.

## Integration and remaining limits

This result qualifies the specified standalone source/ELF. The root branch advanced to c6c00e2b42dc86cc4854e7b9baee7de5f5f115ed; the minimal 23-path patch currently conflicts only in irq.rs context near line79. No production file or production index was changed. Root must merge that context deliberately, preserve its independent newer deny work, and requalify/re-audit the actual merged ELF before using these windows. Other source/compiler changes can change inlining and stack layout; 784 is not a universal constant across builds.

Unsupported FIQ sources, invalid CPU state and missing published CPU0 can reach panic formatting. Synchronous MMIO/stack faults use the separate fatal path; no returning guarantee is claimed there. LL/SC retry loops, integer division, Device accesses/DSB completion and remote Gate holds have no demonstrated physical time bound. Uncovered masked kernel paths, Apple routing/comparator/IPI delivery, raw-page GPIO/PMGR retention, codec/gain/shutdown readback and physical SDZ-to-silence remain unqualified. Native high remains false. No native hardware action or queue was used.

The original and guarded normal/metadata ELF, images and Cargo caches are consumed and are removed after this audit; primary logs/disassembly/receipts and immutable Git source remain. The shared source projection and small patches remain solely for root's live review/adoption. audit.py is a source-specific receipt extractor with manually reviewed exclusions, not a general sound verifier. Reproduce its final run with audit.py EVIDENCE_DIRECTORY bf76895c2ccd58fa52b9588af19676e37f62096e7431a5e7792f65d92ed54805. Build commands, compiler versions and exact flags are retained in the qualification and metadata receipts.
