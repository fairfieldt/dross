.section .text
.balign 4
.global trap_entry
trap_entry:
    csrrw sp, sscratch, sp
    bnez sp, 1f
    csrrw sp, sscratch, sp
    // Kernel trap on the stack currently in use: verify the 416-byte frame fits inside
    // [stack.limit, stack.top] before pushing anything, switching to the panic stack on violation.
    csrw sscratch, t0
    beqz tp, 5f
    lw t0, {STACK_LIMIT}(tp)
    addi t0, t0, 416
    bltu sp, t0, kernel_stack_overflow
    lw t0, {STACK_TOP}(tp)
    bltu t0, sp, kernel_stack_outside
5:
    csrr t0, sscratch
    csrw sscratch, zero
    addi sp, sp, -416
    sw t0, 20(sp)
    addi t0, sp, 416
    j 2f
1:
    addi sp, sp, -416
    sw t0, 20(sp)
    csrr t0, sscratch
2:
    sw zero, 0(sp)
    sw zero, 140(sp)
    sw t0, 8(sp)
    csrw sscratch, zero
    sw x1, 4(sp)
    sw x3, 12(sp)
    sw x4, 16(sp)
    sw x6, 24(sp)
    sw x7, 28(sp)
    sw x8, 32(sp)
    sw x9, 36(sp)
    sw x10, 40(sp)
    sw x11, 44(sp)
    sw x12, 48(sp)
    sw x13, 52(sp)
    sw x14, 56(sp)
    sw x15, 60(sp)
    sw x16, 64(sp)
    sw x17, 68(sp)
    sw x18, 72(sp)
    sw x19, 76(sp)
    sw x20, 80(sp)
    sw x21, 84(sp)
    sw x22, 88(sp)
    sw x23, 92(sp)
    sw x24, 96(sp)
    sw x25, 100(sp)
    sw x26, 104(sp)
    sw x27, 108(sp)
    sw x28, 112(sp)
    sw x29, 116(sp)
    sw x30, 120(sp)
    sw x31, 124(sp)
    csrr t0, sepc
    sw t0, 128(sp)
    csrr t0, sstatus
    sw t0, 132(sp)
    csrr t0, scause
    sw t0, 136(sp)
    fsd f0, 144(sp)
    fsd f1, 152(sp)
    fsd f2, 160(sp)
    fsd f3, 168(sp)
    fsd f4, 176(sp)
    fsd f5, 184(sp)
    fsd f6, 192(sp)
    fsd f7, 200(sp)
    fsd f8, 208(sp)
    fsd f9, 216(sp)
    fsd f10, 224(sp)
    fsd f11, 232(sp)
    fsd f12, 240(sp)
    fsd f13, 248(sp)
    fsd f14, 256(sp)
    fsd f15, 264(sp)
    fsd f16, 272(sp)
    fsd f17, 280(sp)
    fsd f18, 288(sp)
    fsd f19, 296(sp)
    fsd f20, 304(sp)
    fsd f21, 312(sp)
    fsd f22, 320(sp)
    fsd f23, 328(sp)
    fsd f24, 336(sp)
    fsd f25, 344(sp)
    fsd f26, 352(sp)
    fsd f27, 360(sp)
    fsd f28, 368(sp)
    fsd f29, 376(sp)
    fsd f30, 384(sp)
    fsd f31, 392(sp)
    frcsr t0
    sw t0, 400(sp)
    sw zero, 404(sp)
    // Reload this CPU's PerCpu pointer from the kernel stack's top padding word on user traps.
    lw t0, 132(sp)
    andi t0, t0, 256
    bnez t0, 4f
    lw tp, 408(sp)
4:
    mv a0, sp
    call rv_trap
.global trap_return
trap_return:
    lw t0, 128(sp)
    csrw sepc, t0
    lw t0, 132(sp)
    csrw sstatus, t0
    andi t0, t0, 256
    bnez t0, 3f
    addi t0, sp, 416
    csrw sscratch, t0
3:
    fld f0, 144(sp)
    fld f1, 152(sp)
    fld f2, 160(sp)
    fld f3, 168(sp)
    fld f4, 176(sp)
    fld f5, 184(sp)
    fld f6, 192(sp)
    fld f7, 200(sp)
    fld f8, 208(sp)
    fld f9, 216(sp)
    fld f10, 224(sp)
    fld f11, 232(sp)
    fld f12, 240(sp)
    fld f13, 248(sp)
    fld f14, 256(sp)
    fld f15, 264(sp)
    fld f16, 272(sp)
    fld f17, 280(sp)
    fld f18, 288(sp)
    fld f19, 296(sp)
    fld f20, 304(sp)
    fld f21, 312(sp)
    fld f22, 320(sp)
    fld f23, 328(sp)
    fld f24, 336(sp)
    fld f25, 344(sp)
    fld f26, 352(sp)
    fld f27, 360(sp)
    fld f28, 368(sp)
    fld f29, 376(sp)
    fld f30, 384(sp)
    fld f31, 392(sp)
    lw t0, 400(sp)
    fscsr t0
    lw x1, 4(sp)
    lw x3, 12(sp)
    // Restore user tp only on return to U-mode; in S-mode keep this CPU's PerCpu pointer.
    lw t0, 132(sp)
    andi t0, t0, 256
    bnez t0, 8f
    lw x4, 16(sp)
8:
    lw x5, 20(sp)
    lw x6, 24(sp)
    lw x7, 28(sp)
    lw x8, 32(sp)
    lw x9, 36(sp)
    lw x10, 40(sp)
    lw x11, 44(sp)
    lw x12, 48(sp)
    lw x13, 52(sp)
    lw x14, 56(sp)
    lw x15, 60(sp)
    lw x16, 64(sp)
    lw x17, 68(sp)
    lw x18, 72(sp)
    lw x19, 76(sp)
    lw x20, 80(sp)
    lw x21, 84(sp)
    lw x22, 88(sp)
    lw x23, 92(sp)
    lw x24, 96(sp)
    lw x25, 100(sp)
    lw x26, 104(sp)
    lw x27, 108(sp)
    lw x28, 112(sp)
    lw x29, 116(sp)
    lw x30, 120(sp)
    lw x31, 124(sp)
    lw sp, 8(sp)
    sret

kernel_stack_overflow:
    li a7, 0
    j 7f
kernel_stack_outside:
    li a7, 1
7:
    csrw sscratch, zero
    mv a2, sp
    lw a4, {PANIC_STACK}(tp)
    li a5, {PANIC_STACK_BYTES}
    sub a5, a4, a5
    lw a6, {STACK_LIMIT}(tp)
    beq a5, a6, 6f
    sw a5, {STACK_LIMIT}(tp)
    sw zero, {STACK_LIMIT_HI}(tp)
    sw a4, {STACK_TOP}(tp)
    sw zero, {STACK_TOP_HI}(tp)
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
