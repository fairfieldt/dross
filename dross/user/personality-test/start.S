#if defined(__riscv)
.global _start
_start:
    mv a0, sp
    andi sp, sp, -16
    call entry
    unimp
#elif defined(__aarch64__)
.global _start
_start:
    mov x0, sp
    and sp, x0, #-16
    bl entry
    brk #0
#else
.global _start
_start:
    mov %rsp, %rdi
    and $-16, %rsp
    call entry
    ud2

#endif
