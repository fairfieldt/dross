/*
 * Step 2: ABL's handoff. x0 = DTB and x1-x3 = 0, EL1h, DAIF masked, MMU and caches
 * off, entered at the load address despite the header's text_offset, with the
 * other CPUs off. Then the same again after PSCI SYSTEM_RESET, with a CPU left
 * running across it.
 */
#include "probe.h"

const char probe_name[] = "abl";

#define DTB_ADDR 0x83200000UL
#define INITRD_ADDR 0x83400000UL
#define RESET_MARK 0x80000000UL
#define RESET_MAGIC 0x52534554U
#define PSCI_SYSTEM_RESET 0x84000009UL

extern char _start[];
extern char secondary_entry[];

static volatile u64 secondary_ran;

void secondary_main(u64 context)
{
    secondary_ran = context;
    for (;;) {
        __asm__ volatile("wfe");
    }
}

static void check_handoff(u64 x0, u64 x1, u64 x2, u64 x3)
{
    u64 pc;

    __asm__ volatile("adr %0, _start" : "=r"(pc));
    check("x0 is the DTB", x0, DTB_ADDR);
    check("x1", x1, 0);
    check("x2", x2, 0);
    check("x3", x3, 0);
    check("entered at the load address", pc, 0x80080000);
    check("header's text_offset differs", RD64((u64)_start + 8), 0x200000);
    check("CurrentEL", SYSREG_R(CurrentEL) >> 2, 1);
    check("SPSel (EL1h)", SYSREG_R(SPSel), 1);
    check("SCTLR M, C, I off", SYSREG_R(sctlr_el1) & 0x1005, 0);
    check("FDT magic at x0", __builtin_bswap32(RD32(x0)), 0xd00dfeed);
    check("initrd at its address", RD64(INITRD_ADDR), 0x4d2d445254494e49);
    for (u64 n = 1; n < 8; n++) {
        check("other CPU off", smc(PSCI_AFFINITY_INFO, n << 8, 0, 0), 1);
    }
}

void probe_main(u64 x0, u64 x1, u64 x2, u64 x3)
{
    /* DAIF is read here, before anything could have changed it. */
    check("DAIF masked", SYSREG_R(daif), 0x3c0);
    check_handoff(x0, x1, x2, x3);

    if (RD32(RESET_MARK) != RESET_MAGIC) {
        WR32(RESET_MARK, RESET_MAGIC);
        check("CPU_ON before reset", smc(PSCI_CPU_ON, 3 << 8, (u64)secondary_entry, 0x33), 0);
        while (secondary_ran != 0x33) {
            cpu_relax();
        }
        check("cpu 3 is on", smc(PSCI_AFFINITY_INFO, 3 << 8, 0, 0), 0);
        smc(PSCI_SYSTEM_RESET, 0, 0, 0);
        for (;;) {
            cpu_relax();
        }
    }
    puts_("came back through SYSTEM_RESET\n");
}
