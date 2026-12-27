/* Motorola 68040 exception entry and return.
 *
 * The CPU stacks its exception frame (format $0/$1=$8, $2/$3=$c, $4=$10, $7=$3c) on the
 * active supervisor stack. m68k_trap_entry masks interrupts, builds a 288-byte Frame
 * below that CPU frame, saves D0-D7/A0-A6 (zero-extended to u64 big-endian), PC, SR and
 * user USP, and calls m68k_trap(&Frame). The original CPU frame stays untouched above
 * the Frame so RTE sees 68040 continuation state; trap_return writes the final SR/PC
 * back into it and executes RTE.
 */
.equ FRAME_SIZE, 288

.section .text
.balign 4
.global m68k_trap_entry
m68k_trap_entry:
    move.w #0x2700,%sr
    lea -FRAME_SIZE(%sp),%sp

    /* D0-D7: slot n at 8*n, high 32 bits zero, low 32 bits value. */
    clr.l 0(%sp)
    move.l %d0,4(%sp)
    clr.l 8(%sp)
    move.l %d1,12(%sp)
    clr.l 16(%sp)
    move.l %d2,20(%sp)
    clr.l 24(%sp)
    move.l %d3,28(%sp)
    clr.l 32(%sp)
    move.l %d4,36(%sp)
    clr.l 40(%sp)
    move.l %d5,44(%sp)
    clr.l 48(%sp)
    move.l %d6,52(%sp)
    clr.l 56(%sp)
    move.l %d7,60(%sp)

    /* A0-A6: slots 8..14. */
    clr.l 64(%sp)
    move.l %a0,68(%sp)
    clr.l 72(%sp)
    move.l %a1,76(%sp)
    clr.l 80(%sp)
    move.l %a2,84(%sp)
    clr.l 88(%sp)
    move.l %a3,92(%sp)
    clr.l 96(%sp)
    move.l %a4,100(%sp)
    clr.l 104(%sp)
    move.l %a5,108(%sp)
    clr.l 112(%sp)
    move.l %a6,116(%sp)

    /* Clear A7, PC, SR slots, then TLS/reserved slots and all private fields. */
    clr.l 120(%sp)
    clr.l 124(%sp)
    clr.l 128(%sp)
    clr.l 132(%sp)
    clr.l 136(%sp)
    clr.l 140(%sp)
    moveq #0,%d0
    lea 144(%sp),%a0
    moveq #35,%d1
1:
    move.l %d0,(%a0)+
    dbra %d1,1b
    /* After 36 longs, A0 = Frame + 288 = S0, the CPU exception frame address. */

    /* frame_sp field (offset 216, u64 big-endian). */
    move.l %a0,220(%sp)

    /* Stacked SR and PC from the CPU exception frame. */
    move.w (%a0),%d0
    and.l #0xffff,%d0
    move.l %d0,140(%sp)
    move.l 2(%a0),%d1
    move.l %d1,132(%sp)

    /* User USP -> A7 slot only for user-mode exceptions (stacked SR S bit clear). */
    btst #13,%d0
    bne.s 2f
    move.l %usp,%a1
    move.l %a1,124(%sp)
2:
    move.l %sp,-(%sp)
    jsr m68k_trap
    addq.l #4,%sp
    jmp trap_return

/* trap_return enters with %sp = Frame. Frame is exactly FRAME_SIZE below the CPU frame
 * whose base was saved in frame_sp; negative offsets below are relative to that base.
 */
.global trap_return
trap_return:
    move.w #0x2700,%sr
    move.l 220(%sp),%a0
    move.l %a0,%sp
    /* Final SR/PC into the original CPU frame (format/vector word preserved). */
    move.w -146(%sp),%d0
    move.w %d0,(%sp)
    move.l -156(%sp),%d1
    move.l %d1,2(%sp)
    /* Restore user USP if returning to user mode. */
    btst #13,%d0
    bne.s 1f
    move.l -164(%sp),%a1
    move.l %a1,%usp
1:
    /* Restore D0-D7 and A0-A6 from Frame slots. */
    move.l -284(%sp),%d0
    move.l -276(%sp),%d1
    move.l -268(%sp),%d2
    move.l -260(%sp),%d3
    move.l -252(%sp),%d4
    move.l -244(%sp),%d5
    move.l -236(%sp),%d6
    move.l -228(%sp),%d7
    move.l -220(%sp),%a0
    move.l -212(%sp),%a1
    move.l -204(%sp),%a2
    move.l -196(%sp),%a3
    move.l -188(%sp),%a4
    move.l -180(%sp),%a5
    move.l -172(%sp),%a6
    rte

/* 256-entry vector table; m68k_vectors is 1 KiB aligned for VBR. */
.section .rodata,"a"
.balign 1024
.global m68k_vectors
m68k_vectors:
    .rept 256
    .long m68k_trap_entry
    .endr
