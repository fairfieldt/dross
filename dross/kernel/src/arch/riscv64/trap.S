.section .text
.balign 4
.global trap_entry
trap_entry:
    csrrw sp, sscratch, sp
    bnez sp, 1f
    csrrw sp, sscratch, sp
    // From the kernel, on the stack it was using. If that ran into the guard page below, or past it, pushing the
    // frame faults again, and so on until the frames reach whatever is mapped below, such as another stack. So look
    // first: the frame must fit between the stack's limit and its top, which change only with the stack pointer.
    // sscratch is zero in the kernel: it holds t0 meanwhile. tp is zero only before cpu::init.
    csrw sscratch, t0
    beqz tp, 5f
    ld t0, {STACK_LIMIT}(tp)
    addi t0, t0, 560
    bltu sp, t0, kernel_stack_overflow
    ld t0, {STACK_TOP}(tp)
    bltu t0, sp, kernel_stack_outside
5:
    csrr t0, sscratch
    csrw sscratch, zero
    addi sp, sp, -560
    sd t0, 40(sp)
    addi t0, sp, 560
    j 2f
1:
    addi sp, sp, -560
    sd t0, 40(sp)
    csrr t0, sscratch
2:
    sd zero, 0(sp)
    sd zero, 280(sp)
    sd t0, 16(sp)
    csrw sscratch, zero
    sd x1, 8(sp)
    sd x3, 24(sp)
    sd x4, 32(sp)
    sd x6, 48(sp)
    sd x7, 56(sp)
    sd x8, 64(sp)
    sd x9, 72(sp)
    sd x10, 80(sp)
    sd x11, 88(sp)
    sd x12, 96(sp)
    sd x13, 104(sp)
    sd x14, 112(sp)
    sd x15, 120(sp)
    sd x16, 128(sp)
    sd x17, 136(sp)
    sd x18, 144(sp)
    sd x19, 152(sp)
    sd x20, 160(sp)
    sd x21, 168(sp)
    sd x22, 176(sp)
    sd x23, 184(sp)
    sd x24, 192(sp)
    sd x25, 200(sp)
    sd x26, 208(sp)
    sd x27, 216(sp)
    sd x28, 224(sp)
    sd x29, 232(sp)
    sd x30, 240(sp)
    sd x31, 248(sp)
    csrr t0, sepc
    sd t0, 256(sp)
    csrr t0, sstatus
    sd t0, 264(sp)
    csrr t0, scause
    sd t0, 272(sp)
    fsd f0, 288(sp)
    fsd f1, 296(sp)
    fsd f2, 304(sp)
    fsd f3, 312(sp)
    fsd f4, 320(sp)
    fsd f5, 328(sp)
    fsd f6, 336(sp)
    fsd f7, 344(sp)
    fsd f8, 352(sp)
    fsd f9, 360(sp)
    fsd f10, 368(sp)
    fsd f11, 376(sp)
    fsd f12, 384(sp)
    fsd f13, 392(sp)
    fsd f14, 400(sp)
    fsd f15, 408(sp)
    fsd f16, 416(sp)
    fsd f17, 424(sp)
    fsd f18, 432(sp)
    fsd f19, 440(sp)
    fsd f20, 448(sp)
    fsd f21, 456(sp)
    fsd f22, 464(sp)
    fsd f23, 472(sp)
    fsd f24, 480(sp)
    fsd f25, 488(sp)
    fsd f26, 496(sp)
    fsd f27, 504(sp)
    fsd f28, 512(sp)
    fsd f29, 520(sp)
    fsd f30, 528(sp)
    fsd f31, 536(sp)
    frcsr t0
    sd t0, 544(sp)
    // Saved user TP is untrusted. The scheduler writes the owning PerCpu
    // pointer into the top padding word of every selected kernel stack.
    ld t0, 264(sp)
    andi t0, t0, 256
    bnez t0, 4f
    ld tp, 552(sp)
4:
    mv a0, sp
    call rv_trap
.global trap_return
trap_return:
    ld t0, 256(sp)
    csrw sepc, t0
    ld t0, 264(sp)
    csrw sstatus, t0
    andi t0, t0, 256
    bnez t0, 3f
    addi t0, sp, 560
    csrw sscratch, t0
3:
    fld f0, 288(sp)
    fld f1, 296(sp)
    fld f2, 304(sp)
    fld f3, 312(sp)
    fld f4, 320(sp)
    fld f5, 328(sp)
    fld f6, 336(sp)
    fld f7, 344(sp)
    fld f8, 352(sp)
    fld f9, 360(sp)
    fld f10, 368(sp)
    fld f11, 376(sp)
    fld f12, 384(sp)
    fld f13, 392(sp)
    fld f14, 400(sp)
    fld f15, 408(sp)
    fld f16, 416(sp)
    fld f17, 424(sp)
    fld f18, 432(sp)
    fld f19, 440(sp)
    fld f20, 448(sp)
    fld f21, 456(sp)
    fld f22, 464(sp)
    fld f23, 472(sp)
    fld f24, 480(sp)
    fld f25, 488(sp)
    fld f26, 496(sp)
    fld f27, 504(sp)
    fld f28, 512(sp)
    fld f29, 520(sp)
    fld f30, 528(sp)
    fld f31, 536(sp)
    ld t0, 544(sp)
    fscsr t0
    ld x1, 8(sp)
    ld x3, 24(sp)
    // tp: the program's own on a return to user mode. In the kernel it is this CPU's PerCpu, and stays so: a trap
    // taken in the kernel can reschedule its thread, which may resume on another CPU, so the tp saved in its frame
    // can be another CPU's. Restoring that one ran this CPU on the other's run queue and stack bounds.
    ld t0, 264(sp)
    andi t0, t0, 256
    bnez t0, 8f
    ld x4, 32(sp)
8:
    ld x5, 40(sp)
    ld x6, 48(sp)
    ld x7, 56(sp)
    ld x8, 64(sp)
    ld x9, 72(sp)
    ld x10, 80(sp)
    ld x11, 88(sp)
    ld x12, 96(sp)
    ld x13, 104(sp)
    ld x14, 112(sp)
    ld x15, 120(sp)
    ld x16, 128(sp)
    ld x17, 136(sp)
    ld x18, 144(sp)
    ld x19, 152(sp)
    ld x20, 160(sp)
    ld x21, 168(sp)
    ld x22, 176(sp)
    ld x23, 184(sp)
    ld x24, 192(sp)
    ld x25, 200(sp)
    ld x26, 208(sp)
    ld x27, 216(sp)
    ld x28, 224(sp)
    ld x29, 232(sp)
    ld x30, 240(sp)
    ld x31, 248(sp)
    ld sp, 16(sp)
    sret

// Reports from this CPU's panic stack, which is the stack checked from then on. Nothing returns here; if the
// report goes wrong on that stack too, the CPU stops.
kernel_stack_overflow:
    li a7, 0
    j 7f
kernel_stack_outside:
    li a7, 1
7:
    csrw sscratch, zero
    mv a2, sp
    ld a4, {PANIC_STACK}(tp)
    li a5, {PANIC_STACK_BYTES}
    sub a5, a4, a5
    ld a6, {STACK_LIMIT}(tp)
    beq a5, a6, 6f
    sd a5, {STACK_LIMIT}(tp)
    sd a4, {STACK_TOP}(tp)
    mv sp, a4
    mv a4, a7
    mv a5, a6
    csrr a0, sepc
    csrr a1, stval
    csrr a3, scause
    call rv_kernel_stack_fault
6:
    wfi
    j 6b
