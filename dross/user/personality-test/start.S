#if defined(__riscv)
.global _start
_start:
    mv a0, sp
    andi sp, sp, -16
    call entry
    unimp
#else
.global _start
_start:
    mov %rsp, %rdi
    and $-16, %rsp
    call entry
    ud2

#endif
