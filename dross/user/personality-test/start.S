.global _start
_start:
    mov %rsp, %rdi
    and $-16, %rsp
    call entry
    ud2
