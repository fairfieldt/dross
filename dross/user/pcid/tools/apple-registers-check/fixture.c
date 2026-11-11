/* SPDX-License-Identifier: GPL-2.0-or-later */
/* Actual pinned PCI/Broadcom functions with ordinary RAM PCI stubs. */
#include <assert.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
typedef uint32_t u32;
typedef uint16_t u16;
typedef uint64_t u64;
typedef uint8_t u8;
struct resource { u64 start, end, flags; };
struct pci_bus_region { u64 start, end; };
struct pci_dev {
    struct resource resource[9];
    void *bus;
    bool is_virtfn, rom_bar_overlap, mmio_always_on;
    int rom_base_reg;
    u32 saved_config_space[64], config[64];
};
/* Fixture-only Linux resource-class bits; these do not address hardware. */
#define IORESOURCE_IO 0x100
#define IORESOURCE_MEM 0x200
#define IORESOURCE_PREFETCH 0x2000
#define IORESOURCE_MEM_64 0x100000
#define IORESOURCE_UNSET 0x20000000
#define IORESOURCE_PCI_FIXED 0x10
#define IORESOURCE_ROM_ENABLE 1
#define PCI_ROM_RESOURCE 6
#define PCI_BRIDGE_MEM_WINDOW 7
#define PCI_BRIDGE_PREF_MEM_WINDOW 8
#define pci_info(d, fmt, name, res) ((void)(d),(void)(name),(void)(res))
#define pci_err(d, fmt, name, a, b) ((void)(d),(void)(name),(void)(a),(void)(b))
static struct resource *pci_resource_n(struct pci_dev *d,int n){ return &d->resource[n]; }
static const char *pci_resource_name(struct pci_dev *d,int n){(void)d;(void)n;return "RAM";}
static bool resource_assigned(const struct resource *r){ return r->flags!=0; }
static void pcibios_resource_to_bus(void *bus,struct pci_bus_region *r,struct resource *s){(void)bus;r->start=s->start;r->end=s->end;}
static int projection;
static void pci_write_config_dword(const struct pci_dev *d,int reg,u32 value){
    struct pci_dev *m=(struct pci_dev *)d;
    if(reg==0x24)value=(value&~0x000f000f)|(m->config[reg/4]&0x000f000f);
    m->config[reg/4]=value;
    if((projection==1 && reg>=0x10 && reg<=0x1c)||(projection==2 && reg==0x20)||(projection==3 && reg==0x24)||(projection==4 && reg==0x80))printf("W 32 %x %08x\n",reg,value);
}
static void pci_read_config_dword(struct pci_dev *d,int reg,u32 *value){*value=d->config[reg/4];}
static void pci_write_config_word(struct pci_dev *d,int reg,u16 value){d->config[reg/4]=(d->config[reg/4]&0xffff0000)|value;}
static void pci_read_config_word(struct pci_dev *d,int reg,u16 *value){*value=(u16)d->config[reg/4];}
#define upper_32_bits(x) ((u32)((x)>>32))
#define CAT_INNER(a,b) a##b
#define CAT(a,b) CAT_INNER(a,b)
#define PAD CAT(pad,__LINE__)
#include "selected.h"
int main(void){
    struct pci_dev d={0};
    d.config[4]=4;d.config[6]=4;d.config[9]=0x00010001;
    d.resource[2]=(struct resource){0xc0000000,0xc0ffffff,IORESOURCE_MEM|IORESOURCE_MEM_64|4};
    d.resource[0]=(struct resource){0xc1000000,0xc100ffff,IORESOURCE_MEM|IORESOURCE_MEM_64|4};
    projection=1;pci_std_update_resource(&d,2);pci_std_update_resource(&d,0);
    d.resource[7]=(struct resource){0xc0000000,0xc10fffff,IORESOURCE_MEM};
    projection=2;pci_setup_bridge_mmio(&d);
    projection=3;pci_setup_bridge_mmio_pref(&d);
    projection=4;u32 offset=brcmf_pcie_buscore_prep_addr(&d,SI_ENUM_BASE_DEFAULT+CHIPCREGOFFS(chipid));
    /* The reviewed narrow policy enables only MSE, using source width/mask. */
    printf("W 16 %x %08x\n",PCI_COMMAND,PCI_COMMAND_MEMORY);
    printf("W 16 %x %08x\n",PCI_COMMAND,PCI_COMMAND_MEMORY);
    assert(!(PCI_COMMAND_MEMORY&PCI_COMMAND_MASTER));
    printf("A %x %x %llx %x\n",(u32)(d.config[6]&PCI_BASE_ADDRESS_MEM_MASK),(u32)(d.config[4]&PCI_BASE_ADDRESS_MEM_MASK),(unsigned long long)((d.config[4]&PCI_BASE_ADDRESS_MEM_MASK)+0x600000000ull),offset);
    for(u32 fields=0;fields<4096;fields++){
        u32 raw=(SOCI_AI<<CID_TYPE_SHIFT)|BRCM_CC_4387_CHIP_ID|(fields<<16);
        printf("I %08x %x %u %u %u %u\n",raw,raw&CID_ID_MASK,(raw&CID_REV_MASK)>>CID_REV_SHIFT,(raw&CID_PKG_MASK)>>CID_PKG_SHIFT,(raw&CID_CC_MASK)>>CID_CC_SHIFT,(raw&CID_TYPE_MASK)>>CID_TYPE_SHIFT);
    }
    return 0;
}
