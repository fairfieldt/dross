/* Entry for sdm845-lite probes: EL1h, MMU off, x0 = DTB on CPU 0. */
    .section .text.boot, "ax"
    .global _start
_start:
    /*
     * An arm64 Image header. text_offset is deliberately not 0x80000: ABL enters
     * at the load address whatever it says, and the abl probe checks that.
     */
    b       1f
    .word   0
    .quad   0x200000                /* text_offset */
    .quad   _end - _start           /* image size */
    .quad   0xa                     /* LE, 4K, anywhere */
    .quad   0, 0, 0
    .ascii  "ARM\x64"
    .word   0
1:
    mov     x19, x0
    mov     x20, x1
    mov     x21, x2
    mov     x22, x3
    bl      set_stack
    adr     x4, vectors
    msr     vbar_el1, x4
    isb
    mrs     x4, daif
    mov     x0, x19
    mov     x1, x20
    mov     x2, x21
    mov     x3, x22
    bl      probe_entry
    b       halt

    /* PSCI CPU_ON target. x0 is the context ID from the call. */
    .global secondary_entry
secondary_entry:
    mov     x19, x0
    bl      set_stack
    adr     x4, vectors
    msr     vbar_el1, x4
    isb
    mov     x0, x19
    bl      secondary_main
halt:
    wfe
    b       halt

set_stack:
    mrs     x4, mpidr_el1
    ubfx    x4, x4, #8, #8
    add     x4, x4, #1
    lsl     x4, x4, #14
    adrp    x5, _stacks
    add     x5, x5, :lo12:_stacks
    add     x5, x5, x4
    mov     sp, x5
    ret

    .macro  vector kind
    .balign 0x80
    stp     x29, x30, [sp, #-16]!
    mov     x29, #\kind
    b       common_vector
    .endm

    .balign 0x800
vectors:
    vector  0
    vector  1
    vector  2
    vector  3
    vector  4   /* current EL, SPx: sync */
    vector  5   /* IRQ */
    vector  6   /* FIQ */
    vector  7   /* SError */
    vector  8
    vector  9
    vector  10
    vector  11
    vector  12
    vector  13
    vector  14
    vector  15

common_vector:
    stp     x0, x1, [sp, #-16]!
    stp     x2, x3, [sp, #-16]!
    stp     x4, x5, [sp, #-16]!
    stp     x6, x7, [sp, #-16]!
    stp     x8, x9, [sp, #-16]!
    stp     x10, x11, [sp, #-16]!
    stp     x12, x13, [sp, #-16]!
    stp     x14, x15, [sp, #-16]!
    stp     x16, x17, [sp, #-16]!
    str     x18, [sp, #-16]!
    mov     x0, x29
    bl      exception_c
    ldr     x18, [sp], #16
    ldp     x16, x17, [sp], #16
    ldp     x14, x15, [sp], #16
    ldp     x12, x13, [sp], #16
    ldp     x10, x11, [sp], #16
    ldp     x8, x9, [sp], #16
    ldp     x6, x7, [sp], #16
    ldp     x4, x5, [sp], #16
    ldp     x2, x3, [sp], #16
    ldp     x0, x1, [sp], #16
    ldp     x29, x30, [sp], #16
    eret
