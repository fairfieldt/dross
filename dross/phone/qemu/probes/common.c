#include "probe.h"

/* A RAM log the harness reads over QMP. Below the load address, so nothing overlaps it. */
#define LOG_ADDR 0x80001000UL
#define LOG_MAGIC 0x31474f4cU
#define LOG_MAX 0x10000UL

static u64 log_pos;
static int failures;
static int console_on;

void console_enable(int on)
{
    console_on = on;
}

void log_init(void)
{
    WR32(LOG_ADDR + 4, 0);
    WR32(LOG_ADDR, LOG_MAGIC);
    log_pos = 0;
    console_on = ((RD32(GENI_BASE + SE_FW_REV_RO) >> 8) & 0xff) == 2;
}

static void console_putc(char c)
{
    WR32(GENI_BASE + SE_M_IRQ_CLEAR, 1);
    WR32(GENI_BASE + SE_TX_TRANS_LEN, 1);
    WR32(GENI_BASE + SE_M_CMD0, 1U << 27);
    WR32(GENI_BASE + SE_TX_FIFO, (u8)c);
    while (!(RD32(GENI_BASE + SE_M_IRQ_STATUS) & 1)) {
        cpu_relax();
    }
    WR32(GENI_BASE + SE_M_IRQ_CLEAR, 1);
}

static void putc_(char c)
{
    if (console_on) {
        console_putc(c);
    }
    if (log_pos < LOG_MAX) {
        WR8(LOG_ADDR + 8 + log_pos, c);
        log_pos++;
        WR32(LOG_ADDR + 4, log_pos);
    }
}

void puts_(const char *s)
{
    while (*s) {
        putc_(*s++);
    }
}

void putu(u64 v)
{
    char buf[24];
    int i = 0;

    do {
        buf[i++] = '0' + v % 10;
        v /= 10;
    } while (v);
    while (i) {
        putc_(buf[--i]);
    }
}

void putx(u64 v)
{
    int started = 0;

    puts_("0x");
    for (int s = 60; s >= 0; s -= 4) {
        int d = (v >> s) & 15;

        if (d || started || s == 0) {
            putc_("0123456789abcdef"[d]);
            started = 1;
        }
    }
}

void note(const char *what, u64 v)
{
    puts_(what);
    puts_(" = ");
    putx(v);
    puts_("\n");
}

void check(const char *what, u64 got, u64 want)
{
    puts_(got == want ? "ok   " : "FAIL ");
    puts_(what);
    puts_(" = ");
    putx(got);
    if (got != want) {
        puts_(" want ");
        putx(want);
        failures++;
    }
    puts_("\n");
}

s64 smc(u64 fn, u64 a1, u64 a2, u64 a3)
{
    register u64 x0 __asm__("x0") = fn;
    register u64 x1 __asm__("x1") = a1;
    register u64 x2 __asm__("x2") = a2;
    register u64 x3 __asm__("x3") = a3;

    __asm__ volatile("smc #0" : "+r"(x0), "+r"(x1), "+r"(x2), "+r"(x3) : :
                     "x4", "x5", "x6", "x7", "x8", "x9", "x10", "x11", "x12",
                     "x13", "x14", "x15", "x16", "x17", "memory");
    return x0;
}

void cpu_relax(void)
{
    __asm__ volatile("yield");
}

void irqs_on(void)
{
    __asm__ volatile("msr daifclr, #2");
}

void irqs_off(void)
{
    __asm__ volatile("msr daifset, #2");
}

void finish(const char *name)
{
    puts_(failures ? "PROBE FAIL " : "PROBE PASS ");
    puts_(name);
    puts_("\n");
    smc(PSCI_SYSTEM_OFF, 0, 0, 0);
    for (;;) {
        __asm__ volatile("wfe");
    }
}

void gicd_init(void)
{
    /* ARE and Group 1 enable: the same bits in both security layouts. */
    WR32(GICD_BASE, 0);
    while (RD32(GICD_BASE) & (1U << 31)) {
        cpu_relax();
    }
    WR32(GICD_BASE, (1 << 4) | (1 << 1));
    while (RD32(GICD_BASE) & (1U << 31)) {
        cpu_relax();
    }
}

u64 gic_cpu_init(void)
{
    u64 affinity = SYSREG_R(mpidr_el1) & 0xffffff;
    u64 rd = GICR_BASE;

    for (;;) {
        u64 typer = RD64(rd + 8);

        if ((typer >> 32) == affinity) {
            break;
        }
        if (typer & (1 << 4)) {
            return 0;
        }
        rd += GICR_STRIDE;
    }
    /* Wake the redistributor. */
    WR32(rd + 0x14, RD32(rd + 0x14) & ~2U);
    while (RD32(rd + 0x14) & 4) {
        cpu_relax();
    }
    /* All SGIs and PPIs in Group 1, disabled, at one priority. */
    WR32(rd + 0x10000 + 0x80, ~0U);
    WR32(rd + 0x10000 + 0x180, ~0U);
    for (int i = 0; i < 32; i += 4) {
        WR32(rd + 0x10000 + 0x400 + i, 0x80808080);
    }
    SYSREG_W(S3_0_C12_C12_5, 7);        /* ICC_SRE_EL1 */
    SYSREG_W(S3_0_C4_C6_0, 0xff);       /* ICC_PMR_EL1 */
    SYSREG_W(S3_0_C12_C12_3, 0);        /* ICC_BPR1_EL1 */
    SYSREG_W(S3_0_C12_C12_4, 0);        /* ICC_CTLR_EL1 */
    SYSREG_W(S3_0_C12_C12_7, 1);        /* ICC_IGRPEN1_EL1 */
    return rd;
}

void ppi_enable(u64 rd, int intid)
{
    WR32(rd + 0x10000 + 0x100, 1U << intid);
}

void spi_setup(int intid, u64 route)
{
    WR32(GICD_BASE + 0x80 + (intid / 32) * 4,
         RD32(GICD_BASE + 0x80 + (intid / 32) * 4) | (1U << (intid % 32)));
    WR8(GICD_BASE + 0x400 + intid, 0x80);
    WR64(GICD_BASE + 0x6000 + intid * 8, route);
    WR32(GICD_BASE + 0x100 + (intid / 32) * 4, 1U << (intid % 32));
}

void exception_c(u64 kind)
{
    if (kind == 5) {
        u32 intid = SYSREG_R(S3_0_C12_C12_0);   /* ICC_IAR1_EL1 */

        if (intid < 1020) {
            irq_handler(intid);
            SYSREG_W(S3_0_C12_C12_1, intid);    /* ICC_EOIR1_EL1 */
        }
        return;
    }
    puts_("EXCEPTION kind ");
    putu(kind);
    puts_(" on mpidr ");
    putx(SYSREG_R(mpidr_el1));
    puts_(" esr ");
    putx(SYSREG_R(esr_el1));
    puts_(" elr ");
    putx(SYSREG_R(elr_el1));
    puts_(" far ");
    putx(SYSREG_R(far_el1));
    puts_("\n");
    check("no unexpected exception", 1, 0);
    finish(probe_name);
}

void probe_entry(u64 x0, u64 x1, u64 x2, u64 x3)
{
    log_init();
    probe_main(x0, x1, x2, x3);
    finish(probe_name);
}

__attribute__((weak)) void secondary_main(u64 context)
{
    (void)context;
}

__attribute__((weak)) void irq_handler(u32 intid)
{
    puts_("unexpected irq ");
    putu(intid);
    puts_("\n");
}
