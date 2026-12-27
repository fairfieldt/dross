/* Motorola 68040 low-level context and privilege helpers.
 * GNU m68k syntax, big-endian, GNU C ABI stack frames.
 */
.section .text
.balign 4

/* Mask supervisor interrupts (IPL 7, supervisor, master state off). */
.global m68k_disable_interrupts
m68k_disable_interrupts:
    move.w #0x2700,%sr
    rts

/* Briefly admit level 6 (the q800 VIA1 timer) only; lower levels stay masked. */
.global m68k_preemption_window
m68k_preemption_window:
    move.w #0x2500,%sr
    nop
    move.w #0x2700,%sr
    rts

/* Idle with level 6 admitted until an interrupt wakes us, then mask again. */
.global m68k_idle_wait
m68k_idle_wait:
    stop #0x2500
    move.w #0x2700,%sr
    rts

.global m68k_get_urp
m68k_get_urp:
    movec %urp,%d0
    rts

.global m68k_load_urp
m68k_load_urp:
    move.l 4(%sp),%d0
    movec %d0,%urp
    pflusha
    nop
    rts

.global m68k_set_vbr
m68k_set_vbr:
    move.l 4(%sp),%d0
    movec %d0,%vbr
    rts

.global m68k_halt_forever
m68k_halt_forever:
    stop #0x2700
    bra.s m68k_halt_forever

/* switch_stack(save, next, slot, limit, top), all args 32-bit.
 * Save 11 callee-saved registers (44 bytes), store SP as a big-endian u64 at *save,
 * update StackBounds at *slot as two big-endian u64s, switch to next, restore, rts.
 */
.global m68k_switch_stack
m68k_switch_stack:
    movem.l %d2-%d7/%a2-%a6,-(%sp)
    move.l 48(%sp),%a0
    clr.l (%a0)
    move.l %sp,4(%a0)
    move.l 56(%sp),%a0
    tst.l %a0
    beq.s 1f
    clr.l (%a0)
    move.l 60(%sp),%d0
    move.l %d0,4(%a0)
    clr.l 8(%a0)
    move.l 64(%sp),%d0
    move.l %d0,12(%a0)
1:
    move.l 52(%sp),%a1
    move.l %a1,%sp
    movem.l (%sp)+,%d2-%d7/%a2-%a6
    rts

/* First code of a new thread: finish the switch, then return to user via trap_return. */
.global thread_start
thread_start:
    jsr thread_entry
    jmp trap_return

/* run_on_stack(slot, limit, top, f, arg_hi, arg_lo) -> never returns */
.global m68k_run_on_stack
m68k_run_on_stack:
    move.l 4(%sp),%a0
    tst.l %a0
    beq.s 1f
    clr.l (%a0)
    move.l 8(%sp),%d0
    move.l %d0,4(%a0)
    clr.l 8(%a0)
    move.l 12(%sp),%d0
    move.l %d0,12(%a0)
1:
    move.l 16(%sp),%a1
    move.l 20(%sp),%d0
    move.l 24(%sp),%d1
    move.l 12(%sp),%a2
    move.l %a2,%sp
    move.l %d1,-(%sp)
    move.l %d0,-(%sp)
    jsr (%a1)
2:
    stop #0x2700
    bra.s 2b

/* call_on_stack(slot, limit, top, f, arg_hi, arg_lo) -> returns */
.global m68k_call_on_stack
m68k_call_on_stack:
    movem.l %d2-%d5/%a2-%a6,-(%sp)
    move.l %sp,%a6
    move.l 40(%a6),%a3
    move.l 48(%a6),%d4
    move.l 52(%a6),%a4
    move.l 56(%a6),%d2
    move.l 60(%a6),%d3
    tst.l %a3
    beq.s 1f
    move.l 4(%a3),%a2
    move.l 12(%a3),%a5
    clr.l (%a3)
    move.l 44(%a6),%d5
    move.l %d5,4(%a3)
    clr.l 8(%a3)
    move.l %d4,12(%a3)
1:
    move.l %d4,%sp
    move.l %d3,-(%sp)
    move.l %d2,-(%sp)
    jsr (%a4)
    move.l %a6,%sp
    tst.l %a3
    beq.s 2f
    clr.l (%a3)
    move.l %a2,4(%a3)
    clr.l 8(%a3)
    move.l %a5,12(%a3)
2:
    movem.l (%sp)+,%d2-%d5/%a2-%a6
    rts
