// QEMU hw/m68k/q800.c direct boot; tag values from Linux's
// uapi/asm/bootinfo.h and bootinfo-mac.h.
#include "kernel.h"

bool quadra_boot(uint32_t records, struct boot *b)
{
    // The boot linker asserts that the record window fits in minimum RAM.
    const uint8_t *p = (const uint8_t *)records;
    const uint8_t *end = p + PAGE;
    uint32_t machine = 0, cpu = 0, mmu = 0, model = 0, scc = 0;
    b->ram_end = b->initrd = b->initrd_len = 0;
    while (end - p >= 4) {
        uint16_t tag = be16(p), size = be16(p + 2);
        if (tag == 0) {
            return machine == 3 && cpu == 4 && mmu == 4 && model == 35 && scc == SCC
                && b->ram_end <= MAX_RAM && !(b->ram_end & (PAGE - 1))
                && b->initrd >= records + PAGE && b->initrd < b->ram_end
                && b->initrd_len && b->initrd_len <= b->ram_end - b->initrd;
        }
        if (size < 4 || (size & 1) || size > end - p) return false;
        if (size == 8) {
            uint32_t value = be32(p + 4);
            switch (tag) {
            case 1: machine = value; break;
            case 2: cpu = value; break;
            case 4: mmu = value; break;
            case 0x8000: model = value; break;
            case 0x8006: scc = value; break;
            }
        } else if (size == 12) {
            if (tag == 5 && be32(p + 4) == 0) b->ram_end = be32(p + 8);
            if (tag == 6) {
                b->initrd = be32(p + 4);
                b->initrd_len = be32(p + 8);
            }
        }
        p += size;
    }
    return false;
}

// ESCC A (the modem port, QEMU serial[0]); B lives at offsets 0 and 4.
#define CONTROL (*(volatile uint8_t *)(SCC + 2))
#define DATA (*(volatile uint8_t *)(SCC + 6))

static void reg_write(uint8_t reg, uint8_t value)
{
    CONTROL = reg;
    CONTROL = value;
}

void serial_init(void)
{
    (void)CONTROL;
    reg_write(9, 0xc0); // hardware reset, master interrupt off
    reg_write(4, 0x44); // x16 clock, one stop, no parity
    reg_write(14, 0);   // no local loopback
    reg_write(3, 0xc1); // RX enabled, 8 bits
    reg_write(5, 0xea); // TX enabled, 8 bits, DTR + RTS
}

void serial_put(uint8_t byte)
{
    if (byte == '\n') serial_put('\r');
    while (!(CONTROL & 4)) {}
    DATA = byte;
}

uint8_t serial_get(void)
{
    while (!(CONTROL & 1)) {}
    return DATA;
}

void print(const char *text)
{
    while (*text) serial_put(*text++);
}

void hex(uint32_t value)
{
    print("0x");
    for (int shift = 28; shift >= 0; shift -= 4)
        serial_put("0123456789abcdef"[(value >> shift) & 15]);
}
