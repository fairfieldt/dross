/* QEMU -kernel begins in supervisor mode, with Linux/m68k boot records
   placed immediately after the image's highest load segment. */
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
    move.l #m68k_vectors,%d0
    movec %d0,%vbr
    pea __bootinfo
    jsr q800_boot
2:  stop #0x2700
    bra 2b

.globl q800_enable_mmu
.type q800_enable_mmu,@function
q800_enable_mmu:
    move.l 4(%sp),%d0
    movec %d0,%srp
    move.l 8(%sp),%d0
    movec %d0,%urp
    moveq #5,%d0                       /* DFC = supervisor data for supervisor-only PFLUSH (An) */
    movec %d0,%dfc
    pflusha
    move.l #0x8000,%d0
    movec %d0,%tc
    nop
    rts

.globl abort
.type abort,@function
abort:
    illegal
    bra abort

.globl q800_flush_atc
q800_flush_atc:
    pflusha
    rts

/* Invalidate the ATC entries for one supervisor page. DFC is supervisor data (5), set once at
   MMU enable, so PFLUSH (An) does not discard user translations. */
.globl q800_flush_supervisor_page
.type q800_flush_supervisor_page,@function
q800_flush_supervisor_page:
    move.l 4(%sp),%a0
    pflush (%a0)
    rts
