#include "q800-abi.h"

.section .text.start,"ax"
.global _start
_start:
    jsr shell
    moveq #0,%d1
    moveq #DROSS_PROCESS_EXIT,%d0
    trap #0

.global call
call:
    move.l %d2,-(%sp)
    move.l 8(%sp),%d0
    move.l 12(%sp),%d1
    move.l 16(%sp),%d2
    trap #0
    move.l (%sp)+,%d2
    rts
