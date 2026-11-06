/* Linked in the TTBR1 range; it runs from any 4 KiB-aligned physical address. */
OUTPUT_ARCH(aarch64)
ENTRY(_start)
SECTIONS {
    . = 0xffffffff80200000;
    .text : ALIGN(4K) { KEEP(*(.text.entry)) __entry_end = .; *(.text .text.*) }
    . = ALIGN(4K); __text_end = .;
    .rodata : ALIGN(4K) { *(.rodata .rodata.*) }
    . = ALIGN(4K); __rodata_end = .;
    .data : ALIGN(4K) { *(.data .data.*) *(.got .got.*) }
    .bss (NOLOAD) : ALIGN(4K) { __bss_start = .; *(.bss .bss.*) *(COMMON) . = ALIGN(4K); __bss_end = .; }
    __kernel_end = ALIGN(4K);
    __image_size = __kernel_end - _start;
    /DISCARD/ : { *(.eh_frame*) *(.comment) }
}
ASSERT(__entry_end - _start <= 4096, "the MMU-on code must fit the one page mapped at its physical address")
