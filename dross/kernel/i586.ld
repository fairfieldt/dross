/* The 32-bit PC kernel (platform/pc). A Multiboot loader puts the image at 1 MiB with paging off: `.boot` (the
 * header and `_start`) is linked there. Everything else runs at the same place in the direct map, which `_start`
 * sets up before jumping to it, and is loaded at its address less KERNEL_VMA. Sections start on page boundaries
 * so that text and read-only data can be write-protected, and so that code and data never share a page (which
 * also suits a Crusoe's translator). */
OUTPUT_FORMAT(elf32-i386)
OUTPUT_ARCH(i386)
ENTRY(_start)

KERNEL_VMA = 0xc0000000;

SECTIONS {
    . = 1M;
    .boot : { KEEP(*(.boot)) }
    . = ALIGN(4K) + KERNEL_VMA;
    .text : AT(ADDR(.text) - KERNEL_VMA) { *(.text .text.*) }
    . = ALIGN(4K); __text_end = .;
    .rodata : AT(ADDR(.rodata) - KERNEL_VMA) { *(.rodata .rodata.*) }
    . = ALIGN(4K); __rodata_end = .;
    .data : AT(ADDR(.data) - KERNEL_VMA) { *(.data .data.*) *(.got .got.*) }
    . = ALIGN(4K);
    .bss (NOLOAD) : AT(ADDR(.bss) - KERNEL_VMA) { __bss_start = .; *(.bss .bss.*) *(COMMON) . = ALIGN(4); __bss_end = .; }
    __kernel_end = ALIGN(4K);
    /DISCARD/ : { *(.eh_frame*) *(.comment) *(.note*) }
}
