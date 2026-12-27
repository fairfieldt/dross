#pragma once
#include <stdbool.h>
#include <stdint.h>

enum { PAGE = 4096, USER_BASE = 0x10000000, STACK_TOP = 0x11000000 };
enum { SCC = 0x5000c020, MAX_RAM = 128 << 20 };

struct boot {
    uint32_t ram_end, initrd, initrd_len;
};

static inline uint16_t be16(const uint8_t *p)
{
    return (uint16_t)p[0] << 8 | p[1];
}
static inline uint32_t be32(const uint8_t *p)
{
    return (uint32_t)be16(p) << 16 | be16(p + 2);
}

bool quadra_boot(uint32_t records, struct boot *boot);
void serial_init(void);
void serial_put(uint8_t byte);
uint8_t serial_get(void);
void print(const char *text);
void hex(uint32_t value);

_Noreturn void fail(const char *message);
void frames_init(uint32_t start, const struct boot *boot);
uint32_t frame_alloc(void);
bool map(uint32_t root, uint32_t va, uint32_t pa, bool user, bool write);
uint32_t user_byte(uint32_t root, uint32_t va);
uint32_t load_task(const uint8_t *elf, uint32_t len, uint32_t root);
