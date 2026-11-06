OUTPUT_ARCH(riscv)
ENTRY(_start)
SECTIONS {
    . = 0x80200000;
    .text : ALIGN(4K) { KEEP(*(.text.entry)) *(.text .text.*) }
    . = ALIGN(4K); __text_end = .;
    .rodata : ALIGN(4K) { *(.rodata .rodata.*) }
    . = ALIGN(4K); __rodata_end = .;
    .data : ALIGN(4K) { *(.data .data.*) *(.sdata .sdata.*) *(.got .got.*) }
    .bss (NOLOAD) : ALIGN(4K) { __bss_start = .; *(.bss .bss.*) *(.sbss .sbss.*) *(COMMON) __bss_end = .; }
    __kernel_end = ALIGN(4K);
    /DISCARD/ : { *(.eh_frame*) *(.comment) }
}
