/*
 * Step 1: eight CPUs at Aff1 under HVF. PSCI over SMC, redistributor lookup by
 * affinity, per-CPU timers at INTIDs 18 and 19, SGIs and routed SPIs reaching
 * only the CPU they name, CPU_OFF and a second CPU_ON.
 */
#include "probe.h"

const char probe_name[] = "smp";

#define NCPU 8
#define SGI_PING 1
#define SGI_STOP 2
#define TEST_SPI (32 + 354)

extern char secondary_entry[];

static volatile struct {
    u64 up, mpidr, midr, el, sctlr, cntfrq, rd, context;
    u64 virt_intid, phys_intid, sgi, spi, stray;
} st[NCPU];

static int me(void)
{
    return (SYSREG_R(mpidr_el1) >> 8) & 0xff;
}

void irq_handler(u32 intid)
{
    int n = me();

    switch (intid) {
    case 19:
        SYSREG_W(cntv_ctl_el0, 2);
        st[n].virt_intid = intid;
        break;
    case 18:
        SYSREG_W(cntp_ctl_el0, 2);
        st[n].phys_intid = intid;
        break;
    case SGI_PING:
        st[n].sgi++;
        break;
    case SGI_STOP:
        st[n].up = 2;
        break;
    case TEST_SPI:
        st[n].spi++;
        break;
    default:
        st[n].stray = intid;
        break;
    }
}

static void timers_test(int n, u64 rd)
{
    u64 ticks = SYSREG_R(cntfrq_el0) / 200;

    ppi_enable(rd, 18);
    ppi_enable(rd, 19);
    ppi_enable(rd, SGI_PING);
    ppi_enable(rd, SGI_STOP);
    irqs_on();
    SYSREG_W(cntv_tval_el0, ticks);
    SYSREG_W(cntv_ctl_el0, 1);
    while (!st[n].virt_intid) {
        cpu_relax();
    }
    SYSREG_W(cntp_tval_el0, ticks);
    SYSREG_W(cntp_ctl_el0, 1);
    while (!st[n].phys_intid) {
        cpu_relax();
    }
}

static void cpu_common(int n, u64 context)
{
    st[n].context = context;
    st[n].mpidr = SYSREG_R(mpidr_el1);
    st[n].midr = SYSREG_R(midr_el1);
    st[n].el = SYSREG_R(CurrentEL);
    st[n].sctlr = SYSREG_R(sctlr_el1);
    st[n].cntfrq = SYSREG_R(cntfrq_el0);
    st[n].rd = gic_cpu_init();
    if (st[n].rd) {
        timers_test(n, st[n].rd);
    }
}

void secondary_main(u64 context)
{
    int n = me();

    st[n].virt_intid = 0;
    st[n].phys_intid = 0;
    cpu_common(n, context);
    st[n].up = 1;
    while (st[n].up != 2) {
        __asm__ volatile("wfi");
    }
    irqs_off();
    smc(PSCI_CPU_OFF, 0, 0, 0);
    st[n].stray = 0xdead;
    for (;;) {
        __asm__ volatile("wfe");
    }
}

static void send_sgi(int target, int sgi)
{
    /* Aff1 = target, target list bit 0 for Aff0 = 0. */
    SYSREG_W(S3_0_C12_C11_5, ((u64)sgi << 24) | ((u64)target << 16) | 1);
}

static int wait_for(volatile u64 *p, u64 want)
{
    for (u64 i = 0; i < 2000000000UL; i++) {
        if (*p == want) {
            return 1;
        }
        cpu_relax();
    }
    return 0;
}

static void report(int n)
{
    puts_("cpu ");
    putu(n);
    puts_(": mpidr ");
    putx(st[n].mpidr);
    puts_(" midr ");
    putx(st[n].midr);
    puts_(" el ");
    putu(st[n].el >> 2);
    puts_(" rd ");
    putx(st[n].rd);
    puts_(" virt ");
    putu(st[n].virt_intid);
    puts_(" phys ");
    putu(st[n].phys_intid);
    puts_(" sgi ");
    putu(st[n].sgi);
    puts_(" spi ");
    putu(st[n].spi);
    puts_("\n");
    check("  mpidr aff", st[n].mpidr & 0xffffff, (u64)n << 8);
    check("  midr", st[n].midr, n < 4 ? 0x517f803c : 0x516f802d);
    check("  CurrentEL", st[n].el >> 2, 1);
    check("  MMU off", st[n].sctlr & 1, 0);
    check("  redistributor", st[n].rd, GICR_BASE + n * GICR_STRIDE);
    check("  virtual timer INTID", st[n].virt_intid, 19);
    check("  physical timer INTID", st[n].phys_intid, 18);
    check("  no stray interrupt", st[n].stray, 0);
}

void probe_main(u64 dtb, u64 x1, u64 x2, u64 x3)
{
    s64 r;

    (void)dtb; (void)x1; (void)x2; (void)x3;
    check("PSCI version 1.1", smc(PSCI_VERSION, 0, 0, 0), 0x10001);
    check("cpu 1 starts off", smc(PSCI_AFFINITY_INFO, 1 << 8, 0, 0), 1);
    check("GICD_TYPER SPIs", ((RD32(GICD_BASE + 4) & 31) + 1) * 32, 992);
    gicd_init();
    cpu_common(0, 0);

    for (int n = 1; n < NCPU; n++) {
        r = smc(PSCI_CPU_ON, (u64)n << 8, (u64)secondary_entry, 0x1000 + n);
        check("CPU_ON", r, 0);
        check("  came up", wait_for(&st[n].up, 1), 1);
        check("  context ID", st[n].context, 0x1000 + n);
    }
    check("CPU_ON to a CPU already on", smc(PSCI_CPU_ON, 3 << 8, (u64)secondary_entry, 0), (u64)-4);
    check("CPU_ON to a missing CPU", smc(PSCI_CPU_ON, 8 << 8, (u64)secondary_entry, 0), (u64)-2);
    check("CPU_ON to Aff0 form of cpu 1", smc(PSCI_CPU_ON, 1, (u64)secondary_entry, 0), (u64)-2);

    /* Each SGI and SPI must reach the one CPU it names and no other. */
    for (int n = 0; n < NCPU; n++) {
        u64 before = 0;

        for (int m = 0; m < NCPU; m++) {
            before += st[m].sgi;
        }
        send_sgi(n, SGI_PING);
        check("SGI reached its target", wait_for(&st[n].sgi, 1), 1);
        for (int m = 0; m < 1000; m++) {
            cpu_relax();
        }
        u64 after = 0;
        for (int m = 0; m < NCPU; m++) {
            after += st[m].sgi;
        }
        check("  and nothing else", after, before + 1);

        spi_setup(TEST_SPI, (u64)n << 8);
        WR32(GICD_BASE + 0x200 + (TEST_SPI / 32) * 4, 1U << (TEST_SPI % 32));
        check("routed SPI reached its target", wait_for(&st[n].spi, 1), 1);
        WR32(GICD_BASE + 0x180 + (TEST_SPI / 32) * 4, 1U << (TEST_SPI % 32));
    }
    for (int n = 0; n < NCPU; n++) {
        report(n);
    }

    /* Power seven CPUs off, then bring one back. */
    for (int n = 1; n < NCPU; n++) {
        send_sgi(n, SGI_STOP);
        for (u64 i = 0; i < 2000000000UL; i++) {
            if (smc(PSCI_AFFINITY_INFO, (u64)n << 8, 0, 0) == 1) {
                break;
            }
            cpu_relax();
        }
        check("CPU_OFF", smc(PSCI_AFFINITY_INFO, (u64)n << 8, 0, 0), 1);
    }
    st[7].up = 0;
    st[7].rd = 0;
    check("second CPU_ON", smc(PSCI_CPU_ON, 7 << 8, (u64)secondary_entry, 0x2007), 0);
    check("  came up", wait_for(&st[7].up, 1), 1);
    check("  context ID", st[7].context, 0x2007);
    check("  redistributor", st[7].rd, GICR_BASE + 7 * GICR_STRIDE);
    send_sgi(7, SGI_STOP);
}
