/* The 32-bit RISC-V kernel (Sv32, platform/riscv32). OpenSBI loads the image at 0x80400000 (4 MiB above RAM base
 * 0x80000000) with paging off: `.boot` (the RISC-V image header, `_start` and `rv_secondary`) is linked there.
 * Everything else runs in the top-gigabyte direct map at 0xc0400000+ (VMA = LMA + 0x40000000), which `_start` sets
 * up with Sv32 4 MiB superpages before jumping to it. Sections start on page boundaries so text, rodata and data
 * never share a 4 KiB page and can receive strict W^X permissions. */
OUTPUT_ARCH(riscv)
ENTRY(_start)

KERNEL_OFFSET = 0x40000000;

SECTIONS {
    . = 0x80400000;
    .boot : ALIGN(4K) {
        KEEP(*(.text.entry))
        *(.boot .boot.*)
    }
    . = ALIGN(4K);
    __boot_end = .;
    . = . + KERNEL_OFFSET;
    __text_start = .;
    .text : AT(ADDR(.text) - KERNEL_OFFSET) ALIGN(4K) { *(.text .text.*) }
    . = ALIGN(4K); __text_end = .;
    .rodata : AT(ADDR(.rodata) - KERNEL_OFFSET) ALIGN(4K) { *(.rodata .rodata.*) }
    . = ALIGN(4K); __rodata_end = .;
    .data : AT(ADDR(.data) - KERNEL_OFFSET) ALIGN(4K) { *(.data .data.*) *(.sdata .sdata.*) *(.got .got.*) }
    . = ALIGN(4K);
    .bss (NOLOAD) : AT(ADDR(.bss) - KERNEL_OFFSET) ALIGN(4K) {
        __bss_start = .;
        *(.bss .bss.*) *(.sbss .sbss.*) *(COMMON)
        . = ALIGN(4);
        __bss_end = .;
    }
    __kernel_end = ALIGN(4K);
    /DISCARD/ : { *(.eh_frame*) *(.comment) }
}
