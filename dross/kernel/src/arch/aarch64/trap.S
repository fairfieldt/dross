.section .text
// Each vector saves x0 and x1, then says which kind of exception this is.
.macro vector kind
    .balign 0x80
    sub sp, sp, #288
    stp x0, x1, [sp, #0]
    mov x1, #\kind
    b trap_common
.endm
.balign 0x800
.global a64_vectors
a64_vectors:
    // Current EL with SP_EL0: the kernel always runs on SP_EL1.
    vector 2
    vector 2
    vector 2
    vector 2
    // Current EL with SP_EL1. A synchronous exception here is fatal, and may be the stack's own guard page, so its
    // report goes on the CPU's panic stack. SP_EL0 is free as a scratch register: the kernel doesn't use it, and each
    // return to user mode reloads it from that thread's frame. PerCpu.panic_stack is at offset 24.
    .balign 0x80
    msr sp_el0, x0
    mrs x0, tpidr_el1
    ldr x0, [x0, #24]
    mov sp, x0
    mrs x0, sp_el0
    sub sp, sp, #288
    stp x0, x1, [sp, #0]
    mov x1, #0
    b trap_common
    vector 1
    vector 2
    vector 2
    // Lower EL, AArch64.
    vector 0
    vector 1
    vector 2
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

// Until cpu::init installs a64_vectors, which need per-CPU data.
.balign 0x800
.global a64_early_vectors
a64_early_vectors:
.rept 16
    b a64_early_fault
    .balign 0x80
.endr
