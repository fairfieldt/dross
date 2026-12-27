// 68040 7:7:6:12 walk, independent supervisor and user roots. TTRs
// disabled. Supervisor mappings identity-map RAM and the SCC page.
#include "kernel.h"

enum {
    RESIDENT = 1, TABLE = 2, READ_ONLY = 4,
    CACHE_INHIBITED = 0x40, SUPERVISOR = 0x80,
};

// Boot-only frame allocator: reserve the kernel/bootinfo and the initrd.
// Task and page tables live for the lifetime of this single-task profile.
static uint32_t next, limit, reserved_start, reserved_end;

static uint32_t page_up(uint32_t address)
{
    return (address + PAGE - 1) & ~(PAGE - 1);
}

void frames_init(uint32_t start, const struct boot *boot)
{
    next = page_up(start);
    limit = boot->ram_end;
    reserved_start = boot->initrd & ~(PAGE - 1);
    reserved_end = page_up(boot->initrd + boot->initrd_len);
}

uint32_t frame_alloc(void)
{
    if (next == reserved_start) next = reserved_end;
    if (next >= limit) fail("out of frames");
    uint32_t address = next;
    next += PAGE;
    for (uint32_t *p = (uint32_t *)address; p < (uint32_t *)(address + PAGE); ++p)
        *p = 0;
    return address;
}

static uint32_t child(uint32_t *entry, uint32_t mask)
{
    if (!*entry) *entry = frame_alloc() | TABLE;
    return *entry & mask;
}

bool map(uint32_t root, uint32_t va, uint32_t pa, bool user, bool write)
{
    if ((va | pa) & (PAGE - 1)) return false;
    uint32_t *ptr = (uint32_t *)child((uint32_t *)root + (va >> 25), ~511u);
    uint32_t *page = (uint32_t *)child(ptr + ((va >> 18) & 127), ~255u);
    uint32_t *leaf = page + ((va >> 12) & 63);
    if (*leaf) return false;
    *leaf = pa | RESIDENT | CACHE_INHIBITED | (user ? 0 : SUPERVISOR) | (write ? 0 : READ_ONLY);
    return true;
}

// Tables are immutable after boot (except for HW U/M bits). Copyin uses a
// translated physical address, never a user-supplied pointer.
uint32_t user_byte(uint32_t root, uint32_t va)
{
    uint32_t ptr = ((volatile uint32_t *)root)[va >> 25];
    if ((ptr & 3) != TABLE) return 0;
    uint32_t page = ((volatile uint32_t *)(ptr & ~511u))[(va >> 18) & 127];
    if ((page & 3) != TABLE) return 0;
    uint32_t leaf = ((volatile uint32_t *)(page & ~255u))[(va >> 12) & 63];
    if ((leaf & (3 | SUPERVISOR)) != RESIDENT) return 0;
    return (leaf & ~(PAGE - 1)) | (va & (PAGE - 1));
}
