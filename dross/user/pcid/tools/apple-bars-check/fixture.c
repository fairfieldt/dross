/* CPU RAM model only; selected.h contains the actual pinned Linux functions. */
#include <stdint.h>
#include <stdio.h>
#include <stdbool.h>
#include <stdlib.h>
typedef uint32_t u32;
typedef uint64_t u64;
struct pci_dev { unsigned unused; };
static u32 words[] = {4, 0, 4, 0};
static const u32 masks[] = {0xffff8004, UINT32_MAX, 0xffc00004, UINT32_MAX};
static unsigned index_for(unsigned at) {
    if (at < 0x10 || at >= 0x20 || at % 4) abort();
    return (at - 0x10) / 4;
}
static void pci_read_config_dword(struct pci_dev *dev, unsigned at, u32 *value) {
    (void)dev;
    *value = words[index_for(at)];
}
static void pci_write_config_dword(struct pci_dev *dev, unsigned at, u32 value) {
    (void)dev;
    printf("store,%u,%u\n", at, value);
    words[index_for(at)] = value == UINT32_MAX ? masks[index_for(at)] : value;
}
#include "selected.h"
int main(void) {
    struct pci_dev dev = {0};
    u32 sizes[4];
    __pci_size_bars(&dev, 4, PCI_BASE_ADDRESS_0, sizes, false);
    for (unsigned i = 0; i < 4; ++i)
        printf("word,%u,%u,%u\n", PCI_BASE_ADDRESS_0 + 4*i, sizes[i], words[i]);
    for (unsigned bit = 4; bit < 64; ++bit) {
        u64 mask = ~((UINT64_C(1) << bit) - 1);
        u32 lo = (u32)mask | PCI_BASE_ADDRESS_MEM_TYPE_64;
        u32 hi = (u32)(mask >> 32);
        u64 significant = ((u64)hi << 32) | (lo & (u32)PCI_BASE_ADDRESS_MEM_MASK);
        printf("size,%u,%u,%llu\n", lo, hi,
               (unsigned long long)pci_size(0, significant, UINT64_C(0xfffffffffffffff0)));
    }
    return 0;
}
