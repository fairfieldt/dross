/* RAM only. Actual pinned brcmfmac functions are in selected-functions.h. */
#include <stdint.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <errno.h>
#include <setjmp.h>
typedef uint8_t u8;
typedef uint16_t u16;
typedef uint32_t u32;
#define CAT_(a,b) a##b
#define CAT(a,b) CAT_(a,b)
#define PAD CAT(pad,__LINE__)
#include "selected-defs.h"
#include "observed-prefix.h"
#define CORE_CC_REG(base, reg) ((base) + offsetof(struct chipcregs, reg))
#define WARN_ON(x) (x)
#define IS_ERR(x) (0)
#define PTR_ERR(x) (-ENOMEM)
#define GFP_KERNEL 0
#define brcmf_err(...) ((void)0)
#define brcmf_dbg(...) ((void)0)
#define kcalloc(n,s,flags) calloc((n),(s))
#define kfree(p) free(p)
struct brcmf_core { u32 id, base, wrap; u8 rev; };
struct brcmf_chip { u32 chip, enum_base; };
struct brcmf_bus { int unused; };
struct device { int unused; };
struct pci_dev { struct device dev; };
struct brcmf_chip_ops { u32 (*read32)(void *, u32); };
struct brcmf_chip_priv { struct brcmf_chip pub; const struct brcmf_chip_ops *ops; void *ctx; };
struct brcmf_pciedev_info { struct pci_dev *pdev; struct brcmf_chip *ci; };
static struct brcmf_core cores[64];
static unsigned ncores, nwords, reads;
static u32 words[1024], otp_page;
static unsigned otp_index;
static u32 erom_page=0x18ef0000;
static int observed_mode;
static jmp_buf observed_stop;
static struct brcmf_core *brcmf_chip_add_core(struct brcmf_chip_priv *ci, u16 id, u32 base, u32 wrap) {
    (void)ci; if (ncores == 64) abort();
    struct brcmf_core *core = &cores[ncores++];
    *core = (struct brcmf_core){ .id=id, .base=base, .wrap=wrap };
    return core;
}
static struct brcmf_core *brcmf_chip_get_core(struct brcmf_chip *ci, u32 id) {
    (void)ci;
    for (unsigned i=0; i<ncores; i++) if (cores[i].id==id) return &cores[i];
    return NULL;
}
static u32 read32(void *ctx, u32 at) {
    (void)ctx; if (++reads > 8192) abort();
    if (at == 0x180000fc) return erom_page;
    if (observed_mode && at==erom_page+nwords*4) {
        printf("prefix,%u,%u\n",nwords,(at-erom_page)/4);
        longjmp(observed_stop,1);
    }
    if (at < erom_page || (at-erom_page)/4 >= nwords || at%4) abort();
    return words[(at-erom_page)/4];
}
static struct brcmf_bus *dev_get_drvdata(const struct device *dev) { (void)dev; return NULL; }
static void brcmf_pcie_select_core(struct brcmf_pciedev_info *d, u32 id) { (void)d; (void)id; abort(); }
/* A 4387 path must never invoke these ChipCommon-only read/write helpers. */
#define READCC32(d,r) (abort(),0u)
#define WRITECC32(d,r,v) abort()
static u32 brcmf_pcie_buscore_prep_addr(struct pci_dev *p, u32 at) { (void)p; otp_page=at&~4095u; return at&4095u; }
static u16 brcmf_pcie_read_reg16(struct brcmf_pciedev_info *d, u32 offset) {
    (void)d;
    if (otp_page != 0x18825000 || offset != 0x13c + 2*otp_index || otp_index>=368) abort();
    u16 value = otp_index++ ^ 0x5a5a;
    printf("otp,%u,%u,%u\n",otp_page,offset,value);
    return value;
}
static int brcmf_pcie_parse_otp(struct brcmf_pciedev_info *d, u8 *data, u32 length) {
    (void)d;
    if (length!=736 || otp_index!=368) abort();
    for (unsigned i=0;i<368;i++) { u16 value; memcpy(&value,data+i*2,2); if (value != (i^0x5a5a)) abort(); }
    return 0;
}
#include "selected-functions.h"
static u32 cia(u32 id) { return 0x4bf00000 | id<<8 | 1; }
static u32 cib(unsigned rev) { return rev<<24 | 1<<9 | 1; }
static void put(u32 value) { if (nwords==1024) abort(); words[nwords++]=value; }
static void fixture(unsigned c, unsigned rev) {
    nwords=ncores=reads=0;
    put(cia(0x800));put(cib(71)|(c==4?(1<<14|1<<4):(1<<19)));
    if(c==4)put(3);
    put(0x18000005);put(c==4?0x181000c5:0x18100085);put(cia(0x840));put(cib(rev));
    if(c==1){put(0x18824005);put(0x18825005);}
    else if(c==2||c==3){put(0x18864035);put(c==2?0x1000:0x2000);put(0x18824015);}
    else put(0x18824015);
    put(cia(0x827));put(cib(45));put(0x18830005);put(15);
}
int main(void) {
    struct brcmf_chip_ops ops={.read32=read32};
    struct brcmf_chip_priv chip={.pub={.chip=BRCM_CC_4387_CHIP_ID,.enum_base=0x18000000},.ops=&ops};
    if (offsetof(struct chipcregs,eromptr)!=0xfc) abort();
    for(unsigned c=0;c<5;c++)for(unsigned rev=0;rev<256;rev++) {
        fixture(c,rev);if(brcmf_chip_dmp_erom_scan(&chip))abort();
        for(unsigned i=0;i<2;i++){u32 id=i?0x840:0x800;struct brcmf_core *core=brcmf_chip_get_core(&chip.pub,id);if(!core)abort();printf("core,%u,%u,%u,%u,%u\n",c,rev,id,core->base,core->rev);}
    }
    fixture(0,9);if(brcmf_chip_dmp_erom_scan(&chip))abort();
    struct pci_dev pdev={0};struct brcmf_pciedev_info info={.pdev=&pdev,.ci=&chip.pub};
    if(brcmf_pcie_read_otp(&info))abort();
    /* Exact actual20-word prefix. The complete pinned scanner must request
     * word20; the RAM adapter supplies no fabricated continuation or EOT. */
    nwords=20;ncores=reads=0;memcpy(words,observed_prefix,sizeof(observed_prefix));
    erom_page=0x18105000;observed_mode=1;
    if(setjmp(observed_stop)==0){brcmf_chip_dmp_erom_scan(&chip);abort();}
    /* Exact actual153-word prefix. No next CIB or EOT is invented. */
    nwords=153;ncores=reads=0;memcpy(words,observed_prefix41,sizeof(observed_prefix41));
    if(setjmp(observed_stop)==0){brcmf_chip_dmp_erom_scan(&chip);abort();}
    return 0;
}
