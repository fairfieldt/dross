/* Probes run with the MMU off, from the address ABL enters at. */
ENTRY(_start)
SECTIONS
{
    . = 0x80080000;
    .text : { *(.text.boot) *(.text*) }
    .rodata : { *(.rodata*) }
    .data : { *(.data*) }
    . = ALIGN(16);
    .bss : { *(.bss*) *(COMMON) }
    . = ALIGN(4096);
    _stacks = .;
    . += 8 * 16K;
    _end = .;
    /DISCARD/ : { *(.comment) *(.note*) *(.eh_frame*) }
}
