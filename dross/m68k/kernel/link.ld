OUTPUT_ARCH(m68k)
ENTRY(_start)
PHDRS {
    text PT_LOAD FLAGS(5);
    data PT_LOAD FLAGS(6);
}
SECTIONS {
    /* Reset vectors live at 0. QEMU appends the bootinfo records at the
       highest PT_LOAD end, including its zero-fill area. */
    . = 0x10000;
    .text : { KEEP(*(.text.boot)) *(.text .text.*) } :text
    .rodata : { *(.rodata .rodata.*) } :text
    . = ALIGN(4096);
    __writable = .;
    .data : { *(.data .data.*) *(.got .got.*) } :data
    .bss (NOLOAD) : {
        . = ALIGN(4096);
        __bss_start = .;
        *(.bss .bss.* COMMON)
        . = ALIGN(4096);
        . += 16384;
        __stack_top = .;
        __bss_end = .;
    } :data
    __bootinfo = .;
    /DISCARD/ : { *(.eh_frame*) *(.note*) }
}
ASSERT(__bootinfo + 4096 < 0x800000, "kernel exceeds minimum q800 RAM")
