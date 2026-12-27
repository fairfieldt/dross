/* Shared native syscall ABI. d2 is callee-saved in the GNU ABI. */
.text
.globl dross_m68k_syscall
.type dross_m68k_syscall,@function
dross_m68k_syscall:
    move.l %d2,-(%sp)
    move.l 8(%sp),%d0
    move.l 12(%sp),%a0
    move.l 16(%sp),%a1
    trap #0
    move.l %d1,(%a1)
    move.l %d2,4(%a1)
    move.l (%sp)+,%d2
    rts
.size dross_m68k_syscall,.-dross_m68k_syscall

/* LLVM lowers `unreachable` in some generic code to abort with panic=abort. */
.globl abort
.type abort,@function
abort:
    illegal
    bra abort
.size abort,.-abort
