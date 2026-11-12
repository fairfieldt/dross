.section .text
// Each vector saves x0 and x1, then says which kind of exception this is.
.macro vector kind
    .balign 0x80
    sub sp, sp, #288
    stp x0, x1, [sp, #0]
    mov x1, #\kind
    b trap_common
.endm
// IRQ and FIQ use the same guarded stack check. Both remain masked throughout the handler.
.macro kernel_interrupt kind
    .balign 0x80
    msr sp_el0, x0
    mrs x0, tpidr_el1
    ldr x0, [x0, #{STACK_LIMIT}]
    add x0, x0, #288
    cmp sp, x0
    b.lo 1f
    mrs x0, tpidr_el1
    ldr x0, [x0, #{STACK_TOP}]
    cmp sp, x0
    b.hi 1f
    mrs x0, sp_el0
    sub sp, sp, #288
    stp x0, x1, [sp, #0]
    mov x1, #\kind
    b trap_common
1:  mrs x0, sp_el0
    b a64_kernel_sync
.endm
.balign 0x800
.global a64_vectors
a64_vectors:
    // Current EL with SP_EL0: the kernel always runs on SP_EL1.
    vector 2
    vector 2
    vector 2
    vector 2
    // Current EL with SP_EL1. A synchronous exception here is fatal, and may be the stack's own guard page or past
    // it, so its report goes on the CPU's panic stack, with the stack pointer it had above the frame for a64_trap.
    // SP_EL0 is free as a scratch register: the kernel doesn't use it, and each return to user mode reloads it from
    // that thread's frame.
    .balign 0x80
a64_kernel_sync:
    msr sp_el0, x0
    mrs x0, tpidr_el1
    // PerCpu blocks are 4096-aligned. Tag this fatal-entry probe while I/F
    // stay masked: an abort during either early load stops before another load.
    tbnz x0, #0, a64_cutoff_fault_stop
    orr x0, x0, #1
    msr tpidr_el1, x0
    isb
    sub x0, x0, #1
    ldrb w0, [x0, #{CUTOFF_ACTIVE}]
    cbnz w0, a64_cutoff_fault_stop
    mrs x0, tpidr_el1
    sub x0, x0, #1
    ldr x0, [x0, #{PANIC_STACK}]
    // Swap x0 and sp with no third register: sp becomes the panic stack's top, and x0 the stack pointer it had.
    add sp, sp, x0
    sub x0, sp, x0
    sub sp, sp, x0
    // A fault while reporting from the panic stack would start again over that report: stop instead.
    sub x0, sp, x0
    cmp x0, #{PANIC_STACK_BYTES}
    b.ls a64_panic_stop
    sub x0, sp, x0
    str x0, [sp, #-16]!
    // The ordinary fatal path has a panic stack now. Restore the untagged CPU
    // pointer before Rust or any ordinary handler can inspect it.
    mrs x0, tpidr_el1
    sub x0, x0, #1
    msr tpidr_el1, x0
    isb
    mrs x0, sp_el0
    sub sp, sp, #288
    stp x0, x1, [sp, #0]
    mov x1, #0
    b trap_common
    // An interrupt's frame must fit on the stack the kernel runs on, whose bounds change only with the stack
    // pointer. If it doesn't, it's reported as a fatal exception is.
    kernel_interrupt 1
    kernel_interrupt 3
    vector 2
    // Lower EL, AArch64.
    vector 0
    vector 1
    vector 3
    vector 2
    // Lower EL, AArch32: never entered.
    vector 2
    vector 2
    vector 2
    vector 2
trap_common:
    stp x2, x3, [sp, #16]
    stp x4, x5, [sp, #32]
    stp x6, x7, [sp, #48]
    stp x8, x9, [sp, #64]
    stp x10, x11, [sp, #80]
    stp x12, x13, [sp, #96]
    stp x14, x15, [sp, #112]
    stp x16, x17, [sp, #128]
    stp x18, x19, [sp, #144]
    stp x20, x21, [sp, #160]
    stp x22, x23, [sp, #176]
    stp x24, x25, [sp, #192]
    stp x26, x27, [sp, #208]
    stp x28, x29, [sp, #224]
    mrs x2, sp_el0
    stp x30, x2, [sp, #240]
    mrs x2, elr_el1
    mrs x3, spsr_el1
    stp x2, x3, [sp, #256]
    mrs x2, tpidr_el0
    mrs x3, esr_el1
    stp x2, x3, [sp, #272]
    mov x0, sp
    bl a64_trap
.global trap_return
trap_return:
    ldp x2, x3, [sp, #256]
    msr elr_el1, x2
    msr spsr_el1, x3
    ldp x30, x2, [sp, #240]
    msr sp_el0, x2
    ldr x2, [sp, #272]
    msr tpidr_el0, x2
    ldp x0, x1, [sp, #0]
    ldp x2, x3, [sp, #16]
    ldp x4, x5, [sp, #32]
    ldp x6, x7, [sp, #48]
    ldp x8, x9, [sp, #64]
    ldp x10, x11, [sp, #80]
    ldp x12, x13, [sp, #96]
    ldp x14, x15, [sp, #112]
    ldp x16, x17, [sp, #128]
    ldp x18, x19, [sp, #144]
    ldp x20, x21, [sp, #160]
    ldp x22, x23, [sp, #176]
    ldp x24, x25, [sp, #192]
    ldp x26, x27, [sp, #208]
    ldp x28, x29, [sp, #224]
    add sp, sp, #288
    eret

// No stack, memory, formatting, acknowledgement, reclamation or Low attempt.
// Nested entry may have lost SP_EL0 scratch; this path must never return.
.global a64_cutoff_fault_stop
a64_cutoff_fault_stop:
    msr daifset, #3
    isb
1:  wfi
    b 1b

a64_panic_stop:
    wfe
    b a64_panic_stop

// Until cpu::init installs a64_vectors, which need per-CPU data.
.balign 0x800
.global a64_early_vectors
a64_early_vectors:
.rept 16
    b a64_early_fault
    .balign 0x80
.endr
