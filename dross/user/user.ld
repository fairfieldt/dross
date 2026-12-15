/* User programs: static executables at 4 MiB, each segment on pages of its own. A program's notes to the kernel
   (.note.dross: dross_rt's `main!(f, stack = BYTES)`) are read-only data, and a PT_NOTE says where they are. */
ENTRY(_start)

PHDRS {
    text PT_LOAD FLAGS(5);
    rodata PT_LOAD FLAGS(4);
    data PT_LOAD FLAGS(6);
    note PT_NOTE FLAGS(4);
}

SECTIONS {
    . = 0x400000;
    .text : ALIGN(4K) { *(.text .text.*) } :text
    .rodata : ALIGN(4K) { *(.rodata .rodata.*) } :rodata
    .note.dross : ALIGN(4) { KEEP(*(.note.dross)) } :rodata :note
    .data : ALIGN(4K) { *(.data .data.*) *(.sdata .sdata.*) *(.got .got.*) } :data
    /* .data may be empty, making this the first section in the RW segment. */
    .init_array : ALIGN(4K) {
        __init_array_start = .;
        KEEP(*(SORT_BY_INIT_PRIORITY(.init_array.*))) KEEP(*(.init_array))
        __init_array_end = .;
    } :data
    .bss : ALIGN(4K) { *(.bss .bss.*) *(.sbss .sbss.*) *(COMMON) } :data
    /DISCARD/ : { *(.eh_frame*) *(.comment) *(.note*) }
}
