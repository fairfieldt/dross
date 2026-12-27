// Static ELF32/MSB EM_68K boot task. Each segment has private, zeroed pages.
#include "kernel.h"

uint32_t load_task(const uint8_t *elf, uint32_t len, uint32_t root)
{
    enum { STACK = STACK_TOP - 4 * PAGE, LIMIT = STACK - PAGE };
    if (len < 52 || be32(elf) != 0x7f454c46 || elf[4] != 1 || elf[5] != 2 || elf[6] != 1
        || be16(elf + 16) != 2 || be16(elf + 18) != 4 || be32(elf + 20) != 1
        || be16(elf + 40) != 52 || be16(elf + 42) != 32)
        return 0;

    uint32_t entry = be32(elf + 24), phoff = be32(elf + 28), phnum = be16(elf + 44);
    if ((entry & 1) || !phnum || phnum > 16 || phoff > len || phnum * 32 > len - phoff)
        return 0;
    bool executable_entry = false;
    for (uint32_t i = 0; i < phnum; ++i) {
        const uint8_t *h = elf + phoff + i * 32;
        uint32_t type = be32(h);
        if (type == 2 || type == 3) return 0; // no dynamic linker
        if (type != 1) continue;
        uint32_t off = be32(h + 4), va = be32(h + 8);
        uint32_t filesz = be32(h + 16), memsz = be32(h + 20), flags = be32(h + 24);
        if (filesz > memsz || off > len || filesz > len - off || (va & (PAGE - 1))
            || va < USER_BASE || va >= LIMIT || memsz > LIMIT - va || (flags & 3) == 3)
            return 0;
        if ((flags & 1) && entry >= va && entry < va + filesz) executable_entry = true;
        for (uint32_t at = 0; at < memsz; at += PAGE) {
            uint32_t pa = frame_alloc();
            if (!map(root, va + at, pa, true, flags & 2)) return 0;
            for (uint32_t j = 0; j < PAGE && at + j < filesz; ++j)
                ((uint8_t *)pa)[j] = elf[off + at + j];
        }
    }
    if (!executable_entry) return 0;
    for (uint32_t va = STACK; va < STACK_TOP; va += PAGE)
        if (!map(root, va, frame_alloc(), true, true)) return 0;
    return entry;
}
