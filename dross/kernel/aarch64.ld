/* Loaded at physical 0x40200000 on QEMU virt; linked in the TTBR1 range. */
OUTPUT_ARCH(aarch64)
ENTRY(_start)
SECTIONS {
    . = 0xffffffff80200000;
    .text : ALIGN(4K) { KEEP(*(.text.entry)) *(.text .text.*) }
    . = ALIGN(4K); __text_end = .;
    .rodata : ALIGN(4K) { *(.rodata .rodata.*) }
    . = ALIGN(4K); __rodata_end = .;
    .data : ALIGN(4K) { *(.data .data.*) *(.got .got.*) }
    .bss (NOLOAD) : ALIGN(4K) { __bss_start = .; *(.bss .bss.*) *(COMMON) . = ALIGN(4K); __bss_end = .; }
    __kernel_end = ALIGN(4K);
    __image_size = __kernel_end - _start;
    /DISCARD/ : { *(.eh_frame*) *(.comment) }
}
