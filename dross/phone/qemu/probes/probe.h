/* Freestanding helpers for sdm845-lite probes. The MMU stays off throughout. */
#ifndef PROBE_H
#define PROBE_H

typedef unsigned char u8;
typedef unsigned int u32;
typedef unsigned long u64;
typedef long s64;

#define GICD_BASE 0x17a00000UL
#define GICR_BASE 0x17a60000UL
#define GICR_STRIDE 0x20000UL

/*
 * MMIO must be plain ldr and str. Under HVF a writeback or pair form has no
 * syndrome, and QEMU can't emulate it. Linux's readl() is inline assembly for
 * the same reason.
 */
static inline u32 RD32(u64 a)
{
    u32 v;

    __asm__ volatile("ldr %w0, [%1]" : "=r"(v) : "r"(a));
    return v;
}

static inline void WR32(u64 a, u32 v)
{
    __asm__ volatile("str %w0, [%1]" : : "r"(v), "r"(a));
}

static inline u64 RD64(u64 a)
{
    u64 v;

    __asm__ volatile("ldr %0, [%1]" : "=r"(v) : "r"(a));
    return v;
}

static inline void WR64(u64 a, u64 v)
{
    __asm__ volatile("str %0, [%1]" : : "r"(v), "r"(a));
}

static inline void WR8(u64 a, u8 v)
{
    __asm__ volatile("strb %w0, [%1]" : : "r"(v), "r"(a));
}

#define SYSREG_R(name) ({ u64 _v; __asm__ volatile("mrs %0, " #name : "=r"(_v)); _v; })
#define SYSREG_W(name, v) __asm__ volatile("msr " #name ", %0\n isb" : : "r"((u64)(v)))

#define PSCI_VERSION 0x84000000UL
#define PSCI_CPU_OFF 0x84000002UL
#define PSCI_CPU_ON 0xc4000003UL
#define PSCI_AFFINITY_INFO 0xc4000004UL
#define PSCI_SYSTEM_OFF 0x84000008UL

void puts_(const char *s);
void putu(u64 v);
void putx(u64 v);
void check(const char *what, u64 got, u64 want);
void note(const char *what, u64 v);
void finish(const char *name);
void log_init(void);
/* Stops or restarts copying the log to GENI, for tests that use the engine. */
void console_enable(int on);
s64 smc(u64 fn, u64 a1, u64 a2, u64 a3);
void cpu_relax(void);
void irqs_on(void);
void irqs_off(void);

#define GENI_BASE 0xa84000UL
#define SE_FW_REV_RO 0x68
#define SE_STATUS 0x40
#define SE_TX_TRANS_LEN 0x270
#define SE_M_CMD0 0x600
#define SE_M_CMD_CTRL 0x604
#define SE_M_IRQ_STATUS 0x610
#define SE_M_IRQ_EN 0x614
#define SE_M_IRQ_CLEAR 0x618
#define SE_S_CMD0 0x630
#define SE_S_CMD_CTRL 0x634
#define SE_S_IRQ_STATUS 0x640
#define SE_S_IRQ_EN 0x644
#define SE_S_IRQ_CLEAR 0x648
#define SE_TX_FIFO 0x700
#define SE_RX_FIFO 0x780
#define SE_TX_FIFO_STATUS 0x800
#define SE_RX_FIFO_STATUS 0x804
#define SE_TX_WATERMARK 0x80c
#define SE_RX_WATERMARK 0x810
#define SE_GP_LENGTH 0x910
#define SE_IRQ_EN 0xe1c
#define SE_HW_PARAM_0 0xe24
#define SE_HW_PARAM_1 0xe28

/* GICv3 at the fajita tree's addresses. */
void gicd_init(void);
/* Finds this CPU's redistributor by affinity, wakes it, enables the CPU interface. */
u64 gic_cpu_init(void);
void ppi_enable(u64 rd, int intid);
void spi_setup(int intid, u64 route);

/* Each probe supplies these. */
void probe_main(u64 dtb, u64 x1, u64 x2, u64 x3);
void secondary_main(u64 context);
void irq_handler(u32 intid);
extern const char probe_name[];
#endif
