/* 68040 reset and exception boundary. The kernel uses the GNU m68k C ABI;
   explicit 32-bit words here keep the frame independent of compiler layout. */
.section .text.boot,"ax"
.global _start
_start:
    move.w #0x2700,%sr
    lea __stack_top,%sp
    moveq #0,%d0
    movec %d0,%tc
    movec %d0,%cacr
    movec %d0,%itt0
    movec %d0,%itt1
    movec %d0,%dtt0
    movec %d0,%dtt1
    lea __bss_start,%a0
1:  clr.l (%a0)+
    cmpa.l #__bss_end,%a0
    blo 1b
    move.l #vectors,%d0
    movec %d0,%vbr
    pea __bootinfo
    jsr kernel_main
    bra halt

.global enable_mmu
enable_mmu:
    move.l 4(%sp),%d0
    movec %d0,%srp
    move.l 8(%sp),%d0
    movec %d0,%urp
    pflusha
    move.l #0x8000,%d0             /* E=1, P=0 (4 KiB pages) */
    movec %d0,%tc
    nop
    rts

.global enter_user
enter_user:
    move.l 8(%sp),%a0
    move.l %a0,%usp
    move.l 4(%sp),%d0
    lea __stack_top,%sp            /* discard boot frames; ISP for traps */
    clr.w -(%sp)                   /* format 0, vector offset 0 */
    move.l %d0,-(%sp)
    move.w #0x0700,-(%sp)          /* S=0, IPL=7 (polling only) */
    movem.l zero_regs,%d0-%d7/%a0-%a6
    rte

trap0:
    /* The 68040 exception frame is immediately above these saved registers.
       Only d0 is a result; preserve every other user register. */
    movem.l %d0-%d7/%a0-%a6,-(%sp)
    move.l %sp,-(%sp)
    jsr syscall
    addq.l #4,%sp
    move.l %d0,(%sp)
    movem.l (%sp)+,%d0-%d7/%a0-%a6
    rte

fault_entry:
    move.l %sp,-(%sp)
    jsr fault

.global halt
halt:
    stop #0x2700
    bra halt

.section .rodata,"a"
.balign 1024
vectors:
    .rept 32
    .long fault_entry
    .endr
    .long trap0
    .rept 223
    .long fault_entry
    .endr
zero_regs:
    .space 60
