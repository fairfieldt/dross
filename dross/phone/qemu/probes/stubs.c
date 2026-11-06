/*
 * Step 6: the stubs software polls. Each check is what Linux's driver would wait
 * for, so a pass means those drivers wouldn't time out, nothing more.
 */
#include "probe.h"

const char probe_name[] = "stubs";

#define GCC 0x100000UL
#define TLMM 0x3400000UL
#define TLMM_EAST (TLMM + 0x100000UL)
#define PDC 0xb220000UL

static void test_gcc(void)
{
    /* A branch voted through another register, from gcc_qupv3_wrap1_s1_clk. */
    u64 voted_halt = GCC + 0x18144, vote = GCC + 0x5200c;
    /* A branch enabled in its own register, from gcc_ufs_phy_axi_clk. */
    u64 own = GCC + 0x7700c;
    /* gcc_qupv3_wrap1_s1_clk_src */
    u64 rcg = GCC + 0x18148;
    /* ufs_phy_gdsc has no CFG register in the driver's view. pcie_0_gdsc polls one. */
    u64 gdsc = GCC + 0x77004, cfg_gdsc = GCC + 0x6b004;
    /* Voted GDSCs sit 4 bytes apart. */
    u64 voted_gdsc = GCC + 0x7d030, voted_gdsc2 = GCC + 0x7d034;

    check("voted branch starts off", RD32(voted_halt) >> 31, 1);
    WR32(vote, 1U << 23);
    check("voted branch on with its vote", RD32(voted_halt) >> 31, 0);
    WR32(vote, 0);
    check("voted branch off without it", RD32(voted_halt) >> 31, 1);

    check("own branch starts off", RD32(own) >> 31, 1);
    WR32(own, 1);
    check("own branch on", RD32(own) >> 31, 0);
    check("own branch keeps its enable", RD32(own) & 1, 1);
    WR32(own, 0);
    check("own branch off", RD32(own) >> 31, 1);

    check("RCG root is on", RD32(rcg) >> 31, 0);
    WR32(rcg, 1);
    check("CMD_UPDATE clears itself", RD32(rcg) & 1, 0);
    WR32(rcg + 4, 0x2105);
    check("RCG CFG reads back", RD32(rcg + 4), 0x2105);

    check("GDSC starts collapsed", RD32(gdsc) & 1, 1);
    check("  and off", RD32(gdsc) >> 31, 0);
    WR32(gdsc, 0);
    check("GDSC on", RD32(gdsc) >> 31, 1);
    WR32(gdsc, 1);
    check("GDSC off", RD32(gdsc) >> 31, 0);

    check("CFG reports powered down", RD32(cfg_gdsc + 4) & (3U << 15), 1U << 15);
    WR32(cfg_gdsc, 0);
    check("CFG reports powered up", RD32(cfg_gdsc + 4) & (3U << 15), 1U << 16);
    WR32(cfg_gdsc, 1);

    WR32(voted_gdsc, 0);
    check("voted GDSC on", RD32(voted_gdsc) >> 31, 1);
    check("the next one is its own register", RD32(voted_gdsc2) >> 31, 0);
    WR32(voted_gdsc, 1);

    check("GPLL0 locked and active", RD32(GCC) >> 30, 3);
    check("GPLL4 locked and active", RD32(GCC + 0x76000) >> 30, 3);
}

static void test_tlmm(void)
{
    /* GPIO 10, on the east tile. */
    u64 ctl = TLMM_EAST + 0x1000 * 10;
    u64 io = ctl + 4;

    WR32(ctl, (1U << 9));
    WR32(io, 2);
    check("output high reads back", RD32(io) & 3, 3);
    WR32(io, 0);
    check("output low reads back", RD32(io) & 3, 0);
    WR32(ctl, 3);
    check("input pulled up reads high", RD32(io) & 1, 1);
    WR32(ctl, 1);
    check("input pulled down reads low", RD32(io) & 1, 0);
    WR32(ctl + 8, 0x1e2);
    check("interrupt config reads back", RD32(ctl + 8), 0x1e2);
    /* The neighbours of the reserved pins are ordinary. */
    WR32(TLMM_EAST + 0x4000, 0x55);
    check("GPIO 4's tile address reads back", RD32(TLMM_EAST + 0x4000), 0x55);
}

static void test_others(void)
{
    WR32(PDC + 0x110, 0xa);
    check("PDC reads back", RD32(PDC + 0x110), 0xa);
    WR32(PDC + 0x10000 + 0x10, 0xf0);
    check("PDC DRV reads back", RD32(PDC + 0x10000 + 0x10), 0xf0);
    check("QUP wrap1 version", RD32(0xac0000 + 4), 0x10000000);
    check("QUP wrap0 version", RD32(0x8c0000 + 4), 0x10000000);
}

/* What rpmh-rsc.c does to send one active-only request, on the DRV the tree names. */
static void test_rsc(void)
{
    u64 rsc = 0x179e0000, tcs = rsc + 0xd00;
    u64 control = tcs + 672 + 0x14;
    u64 pending = GICD_BASE + 0x200 + (37 / 32) * 4;
    u32 line = 1U << (37 % 32);

    check("RSC version", RD32(rsc), 0x20700);
    check("commands per TCS", RD32(rsc + 0xc) >> 27, 16);
    check("TCSes on DRV 2", (RD32(rsc + 0xc) >> 12) & 0x3f, 8);
    WR32(control, 1U << 16);
    check("TCS control reads back, as write_tcs_reg_sync needs", RD32(control), 1U << 16);
    check("not done before the trigger", RD32(tcs + 4), 0);
    WR32(control, (1U << 16) | (1U << 24));
    check("TCS 1 done on the trigger", RD32(tcs + 4), 2);
    check("no line while disabled", RD32(pending) & line, 0);
    WR32(tcs, 2);
    check("line on SPI 5 when enabled", RD32(pending) & line, line);
    WR32(tcs + 8, 2);
    check("status clears", RD32(tcs + 4), 0);
    check("line falls", RD32(pending) & line, 0);
}

void probe_main(u64 dtb, u64 x1, u64 x2, u64 x3)
{
    (void)dtb; (void)x1; (void)x2; (void)x3;
    test_gcc();
    test_tlmm();
    test_others();
    test_rsc();
}
