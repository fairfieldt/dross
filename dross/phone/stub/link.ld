/* Linked at 0, and every reference is PC-relative, so the flat image runs at any 4 KiB-aligned address. */
ENTRY(_start)
SECTIONS {
    . = 0;
    .text : { KEEP(*(.head)) *(.text .text.*) *(.rodata .rodata.*) }
    .bss (NOLOAD) : { . = ALIGN(16); . += 4096; __stack_top = .; }
    __image_end = .;
    /DISCARD/ : { *(.comment) *(.eh_frame) *(.eh_frame_hdr) *(.note*) }
}
ASSERT(__stack_top % 16 == 0, "misaligned stack")
