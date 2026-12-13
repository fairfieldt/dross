// No 64-bit mode, PAE, APIC, SYSENTER, FXSAVE, SSE or CMS interface.
// enter(port, value): called through the ordinary i386 C ABI with IF clear.
// The return address and callee-saved registers remain on the retained stack.
.section .text
.code32
.global pc_s3_enter
pc_s3_enter:
    pushfl
    pushl %ebp
    pushl %edi
    pushl %esi
    pushl %ebx
    movl %esp, pc_s3_sp
    sgdt pc_s3_gdtr
    sidt pc_s3_idtr
    movw %fs, pc_s3_fs
    movw %gs, pc_s3_gs
    movl %cr0, %eax
    movl %eax, pc_s3_cr0
    movl %cr3, %eax
    movl %eax, pc_s3_cr3
    movl %cr4, %eax
    movl %eax, pc_s3_cr4
    fnsave pc_s3_fp
    rdtsc
    movl %eax, pc_s3_ticks
    movl %edx, pc_s3_ticks+4
    movw 24(%esp), %dx
    movw 28(%esp), %ax
    movl $0x33504344, pc_s3_armed
    wbinvd
    outw %ax, %dx
    // Only a transfer through the FACS can return. Never unwind isolation
    // after a sleep write (sleep can still take effect after OUT retires).
    cli
1:  hlt
    jmp 1b

// Copied to e820-checked conventional RAM just before ENTER; absolute targets
// in this ROM-like template are its *physical* PCs, not linker addresses.
.section .rodata
.balign 16
.code16
.global pc_wake_start
pc_wake_start:
    cli
    // The CMOS owner uses boot's NMI-unmasked policy. Block NMIs across the
    // interval without a usable IDT/stack; selecting B never consumes RTC C.
    movb $0x8b, %al
    outb %al, $0x70
    cld
    ljmp $({wake} >> 4), $(2f-pc_wake_start)
2:  movw %cs, %ax
    movw %ax, %ds
    lgdtl pc_gdtr16-pc_wake_start
    movl %cr0, %eax
    orl $1, %eax
    movl %eax, %cr0
    ljmpl $8, $({wake}+pc_wake32-pc_wake_start)

.balign 8
pc_gdt16:
    .quad 0
    .quad 0x00cf9a000000ffff
    .quad 0x00cf92000000ffff
pc_gdtr16:
    .word 23
    .long {wake}+pc_gdt16-pc_wake_start
.code32
pc_wake32:
    movw $16, %ax
    movw %ax, %ds
    movw %ax, %es
    movw %ax, %ss
    // Before installing a CR3, require an unconsumed checkpoint. No stale
    // FACS invocation can reuse the retained privilege stack a second time.
    cmpl $0x33504344, pc_s3_armed-{direct}
    jne 5f
    movl $0, pc_s3_armed-{direct}
    movl pc_s3_cr4-{direct}, %eax
    movl %eax, %cr4
    movl $(pc_transition_root-{direct}), %eax
    movl %eax, %cr3
    movl pc_s3_cr3-{direct}, %ebx
    movl pc_s3_cr0-{direct}, %eax
    movl %eax, %cr0
    // The transition root maps exactly the first 4 MiB at both aliases. Once
    // on the high alias, switch to the real CR3 (no identity map needed).
    movl $({direct}+{wake}+3f-pc_wake_start), %eax
    jmp *%eax
3:  movl %ebx, %cr3     // EBX loaded before paging is enabled
    movl $pc_wake_high, %eax
    jmp *%eax
5:  hlt
    jmp 5b
.global pc_wake_end
pc_wake_end:

.text
pc_wake_high:
    lgdt pc_s3_gdtr
    lidt pc_s3_idtr
    ljmp $8, $4f
4:  movw $16, %ax
    movw %ax, %ds
    movw %ax, %es
    movw %ax, %ss
    movl pc_s3_sp, %esp
    movw pc_s3_fs, %fs
    movw pc_s3_gs, %gs
    xor %eax, %eax
    lldt %ax
    // The old TSS descriptor is busy; LTR requires an available descriptor.
    movl pc_s3_gdtr+2, %edx
    andb $0xfd, 0x2d(%edx)
    movw $0x28, %ax
    ltr %ax
    frstor pc_s3_fp
    popl %ebx
    popl %esi
    popl %edi
    popl %ebp
    popfl
    ret

.bss
.balign 16
pc_s3_fp:    .space 108
pc_s3_sp:    .space 4
pc_s3_cr0:   .space 4
pc_s3_cr3:   .space 4
pc_s3_cr4:   .space 4
pc_s3_armed: .space 4
.balign 8
.global pc_s3_ticks
pc_s3_ticks: .space 8
pc_s3_gdtr:  .space 6
pc_s3_idtr:  .space 6
pc_s3_fs:    .space 2
pc_s3_gs:    .space 2

// The root lives in kernel memory, never in a userspace mapping, and is never
// used with interrupts enabled. PSE (required even to boot this kernel).
.section .rodata
.balign 4096
pc_transition_root:
    .long 0x83
    .zero 4*(({direct} >> 22)-1)
    .long 0x83
    .zero 4*(1024-({direct} >> 22)-1)
.text
