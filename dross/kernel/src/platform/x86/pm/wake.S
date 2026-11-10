// Private identity mapping covers this one reserved low-memory page. No stack
// is touched until long mode is active on the preserved kernel mapping.
.section .rodata.pm_wake,"a"
.global PM_WAKE_START, PM_WAKE_END, PM_WAKE_FAR, PM_WAKE_GDT, PM_WAKE_GDTR
.global PM_WAKE_LONG, PM_WAKE_CR3, PM_WAKE_STACK, PM_WAKE_CONTEXT, PM_WAKE_ENTRY
.global PM_WAKE_REAL_FAR, PM_WAKE_PROBE
.global PM_AUDIT_ENTER64, PM_AUDIT_REAL_FAR, PM_AUDIT_GDTR64, PM_AUDIT_GDT16
.code16
PM_WAKE_START:
    cli
    cld
    .byte 0xea
PM_WAKE_REAL_FAR:
    .word (PM_WAKE_REAL - PM_WAKE_START)
    .word 0
PM_WAKE_REAL:
    movw %cs, %ax
    movw %ax, %ds
    cmpb $0, (PM_WAKE_PROBE - PM_WAKE_START)
    je 1f
    movb $0xfe, %al
    outb %al, $0x72
    movb (PM_WAKE_PROBE - PM_WAKE_START), %al
    outb %al, $0x73
1:
    movl %cr4, %eax
    orl $0x20, %eax
    movl %eax, %cr4
    movl (PM_WAKE_CR3 - PM_WAKE_START), %eax
    movl %eax, %cr3
    movl $0xc0000080, %ecx
    rdmsr
    orl $0x900, %eax
    wrmsr
    lgdtl (PM_WAKE_GDTR - PM_WAKE_START)
    movl %cr0, %eax
    orl $0x80000001, %eax
    movl %eax, %cr0
    .byte 0x66, 0xea
PM_WAKE_FAR:
    .long 0
    .word 0x08
.balign 8
PM_WAKE_GDT:
    .quad 0
    .quad 0x00af9a000000ffff
    .quad 0x00cf92000000ffff
    .quad 0x00cf9a000000ffff
PM_AUDIT_GDT16:
    .quad 0x00009a000000ffff
PM_WAKE_GDTR:
    .word 39
    .long 0
PM_AUDIT_GDTR64:
    .word 39
    .quad 0
.balign 8
PM_WAKE_CR3:
    .quad 0
PM_WAKE_STACK:
    .quad 0
PM_WAKE_CONTEXT:
    .quad 0
PM_WAKE_ENTRY:
    .quad 0
// pm-probe: the stage to record first thing on the BSP's firmware wake, or zero.
PM_WAKE_PROBE:
    .quad 0
.code64
PM_WAKE_LONG:
    movw $0x10, %ax
    movw %ax, %ds
    movw %ax, %es
    movw %ax, %ss
    xorl %eax, %eax
    movw %ax, %fs
    movw %ax, %gs
    movq PM_WAKE_STACK(%rip), %rsp
    movq PM_WAKE_CONTEXT(%rip), %rdi
    movq PM_WAKE_ENTRY(%rip), %rax
    xorl %ebp, %ebp
    call *%rax
    ud2
// QEMU audit only: enter the same firmware wake vector after leaving long
// mode on an identity-mapped stub. No SLP_EN write or platform S-state entry.
.code64
PM_AUDIT_ENTER64:
    cli
    lgdt PM_AUDIT_GDTR64(%rip)
    movq %cr4, %rax
    andq $-131073, %rax
    movq %rax, %cr4
    pushq $0x18
    leaq PM_AUDIT_ENTER32(%rip), %rax
    pushq %rax
    lretq
.code32
PM_AUDIT_ENTER32:
    movl %cr0, %eax
    andl $0x7fffffff, %eax
    movl %eax, %cr0
    movl $0xc0000080, %ecx
    rdmsr
    andl $0xfffffeff, %eax
    wrmsr
    movl %cr4, %eax
    andl $0xffffffdf, %eax
    movl %eax, %cr4
    .byte 0xea
    .long (PM_AUDIT_ENTER16 - PM_WAKE_START)
    .word 0x20
.code16
PM_AUDIT_ENTER16:
    movw $0x10, %ax
    movw %ax, %ds
    movw %ax, %es
    movw %ax, %ss
    movl %cr0, %eax
    andl $0xfffffffe, %eax
    movl %eax, %cr0
    .byte 0xea
PM_AUDIT_REAL_FAR:
    .word 0
    .word 0
.code64
PM_WAKE_END:
.text

// The checkpoint returns once. On the first path it calls a callback which
// either waits/enters sleep or returns an abort result. A restored CPU resumes
// directly at the same caller with return value 1; no Rust returns-twice frame.
.global pm_checkpoint
.type pm_checkpoint,@function
pm_checkpoint:
    leaq 8(%rsp), %rax
    movq %rax, {rsp}(%rdi)
    movq (%rsp), %rax
    movq %rax, {rip}(%rdi)
    movq %rbx, {rbx}(%rdi)
    movq %rbp, {rbp}(%rdi)
    movq %r12, {r12}(%rdi)
    movq %r13, {r13}(%rdi)
    movq %r14, {r14}(%rdi)
    movq %r15, {r15}(%rdi)
    movq %rdx, %rdi
    subq $8, %rsp
    call *%rsi
    addq $8, %rsp
    ret
.size pm_checkpoint,.-pm_checkpoint

.global pm_restore_checkpoint
.type pm_restore_checkpoint,@function
pm_restore_checkpoint:
    movq {rip}(%rdi), %r11
    movq {rsp}(%rdi), %rsp
    movq {rbx}(%rdi), %rbx
    movq {rbp}(%rdi), %rbp
    movq {r12}(%rdi), %r12
    movq {r13}(%rdi), %r13
    movq {r14}(%rdi), %r14
    movq {r15}(%rdi), %r15
    movl $1, %eax
    jmp *%r11
.size pm_restore_checkpoint,.-pm_restore_checkpoint
