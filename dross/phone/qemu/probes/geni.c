/*
 * Step 3: the GENI UART at 0xa84000 as Linux's qcom_geni_serial.c uses it. FIFO
 * and command behaviour, polled receive, then interrupt-driven receive and
 * transmit on SPI 354. test.py plays the far end and checks what comes back.
 */
#include "probe.h"

const char probe_name[] = "geni";

#define UART_INTID (32 + 354)
#define M_DONE (1U << 0)
#define M_ILLEGAL (1U << 2)
#define M_CANCEL (1U << 4)
#define M_ABORT (1U << 5)
#define M_WM (1U << 30)
#define M_TX_WR_ERR (1U << 29)
#define S_DONE (1U << 0)
#define S_CANCEL (1U << 4)
#define S_ABORT (1U << 5)
#define S_RX_RD_ERR (1U << 24)
#define S_WM (1U << 26)
#define S_LAST (1U << 27)
#define M_ACTIVE (1U << 0)
#define S_ACTIVE (1U << 12)
#define BLOCK 2000

static inline u32 se(u64 reg)
{
    return RD32(GENI_BASE + reg);
}

static inline void se_w(u64 reg, u32 v)
{
    WR32(GENI_BASE + reg, v);
}

static u8 buf[BLOCK + 8];
static volatile u64 rx_len, tx_pos, tx_done, uart_irqs, stray_irqs;
static u64 tx_len;

/* Same as qcom_geni_serial_handle_rx_fifo(). */
static void rx_drain(void)
{
    u32 status = se(SE_RX_FIFO_STATUS);
    u32 words = status & 0x1ffffff;
    u32 last = (status >> 31) ? (status >> 28) & 7 : 0;

    for (u32 i = 0; i < words; i++) {
        u32 word = se(SE_RX_FIFO);
        u32 n = (i == words - 1 && last) ? last : 4;

        for (u32 b = 0; b < n && rx_len < BLOCK + 4; b++) {
            buf[rx_len++] = word >> (8 * b);
        }
    }
}

void irq_handler(u32 intid)
{
    if (intid != UART_INTID) {
        stray_irqs++;
        return;
    }
    uart_irqs++;
    u32 m = se(SE_M_IRQ_STATUS);
    u32 s = se(SE_S_IRQ_STATUS);
    u32 m_en = se(SE_M_IRQ_EN);

    se_w(SE_M_IRQ_CLEAR, m);
    se_w(SE_S_IRQ_CLEAR, s);
    if (s & (S_WM | S_LAST)) {
        rx_drain();
    }
    if (m & m_en & M_WM) {
        u32 room = 16 - se(SE_TX_FIFO_STATUS);

        while (room-- && tx_pos < tx_len) {
            u32 word = 0;

            for (u32 b = 0; b < 4 && tx_pos < tx_len; b++) {
                word |= (u32)buf[tx_pos++] << (8 * b);
            }
            se_w(SE_TX_FIFO, word);
        }
        se_w(SE_M_IRQ_CLEAR, M_WM);
        if (tx_pos == tx_len) {
            se_w(SE_M_IRQ_EN, se(SE_M_IRQ_EN) & ~M_WM);
        }
    }
    if (m & m_en & M_DONE) {
        tx_done = 1;
        se_w(SE_TX_WATERMARK, 0);
        se_w(SE_M_IRQ_EN, se(SE_M_IRQ_EN) & ~(M_WM | M_DONE));
    }
}

static void delay_ms(u64 ms)
{
    u64 end = SYSREG_R(cntvct_el0) + SYSREG_R(cntfrq_el0) * ms / 1000;

    while (SYSREG_R(cntvct_el0) < end) {
        cpu_relax();
    }
}

static void test_identity(void)
{
    check("protocol at GENI_FW_REVISION_RO (Linux's read)", (se(SE_FW_REV_RO) >> 8) & 0xff, 2);
    check("protocol at SE_GENI_FW_REVISION", (se(0x1000) >> 8) & 0xff, 2);
    check("TX FIFO depth", (se(SE_HW_PARAM_0) >> 16) & 0x3f, 16);
    check("TX FIFO width", (se(SE_HW_PARAM_0) >> 24) & 0x3f, 32);
    check("RX FIFO depth", (se(SE_HW_PARAM_1) >> 16) & 0x3f, 16);
    check("idle", se(SE_STATUS) & (M_ACTIVE | S_ACTIVE), 0);
}

/* Everything here goes out on the console, so it runs with the copy off. */
static void test_tx_commands(void)
{
    console_enable(0);
    se_w(SE_M_IRQ_CLEAR, ~0U);
    se_w(SE_TX_WATERMARK, 0);
    check("no watermark at level 0", se(SE_M_IRQ_STATUS) & M_WM, 0);
    se_w(SE_TX_WATERMARK, 2);
    check("watermark with an empty FIFO", se(SE_M_IRQ_STATUS) & M_WM, M_WM);
    se_w(SE_M_IRQ_CLEAR, M_WM);
    check("watermark latches again on clear", se(SE_M_IRQ_STATUS) & M_WM, M_WM);
    se_w(SE_TX_WATERMARK, 0);
    se_w(SE_M_IRQ_CLEAR, ~0U);

    /* Words wait for a command. 5 bytes from 2 words: the extra bytes are dropped. */
    se_w(SE_TX_FIFO, 0x34333231);
    se_w(SE_TX_FIFO, 0x38373635);
    check("words wait for a command", se(SE_TX_FIFO_STATUS), 2);
    check("nothing active yet", se(SE_STATUS) & M_ACTIVE, 0);
    se_w(SE_TX_TRANS_LEN, 5);
    se_w(SE_M_CMD0, 1U << 27);
    check("drained under a command", se(SE_TX_FIFO_STATUS), 0);
    check("short command done", se(SE_M_IRQ_STATUS) & M_DONE, M_DONE);
    check("not active after done", se(SE_STATUS) & M_ACTIVE, 0);
    check("GP_LENGTH counts bytes", se(SE_GP_LENGTH), 5);
    se_w(SE_M_IRQ_CLEAR, M_DONE);

    /* Active until the last byte. */
    se_w(SE_TX_TRANS_LEN, 3);
    se_w(SE_M_CMD0, 1U << 27);
    check("active waiting for data", se(SE_STATUS) & M_ACTIVE, M_ACTIVE);
    check("not done yet", se(SE_M_IRQ_STATUS) & M_DONE, 0);
    se_w(SE_TX_FIFO, 0x000a3039);
    check("done on the last byte", se(SE_M_IRQ_STATUS) & M_DONE, M_DONE);
    se_w(SE_M_IRQ_CLEAR, ~0U);

    /* Cancel and abort finish a command. */
    se_w(SE_TX_TRANS_LEN, 100);
    se_w(SE_M_CMD0, 1U << 27);
    se_w(SE_M_CMD_CTRL, 1U << 2);
    check("cancel", se(SE_M_IRQ_STATUS) & (M_CANCEL | M_DONE), M_CANCEL | M_DONE);
    check("not active after cancel", se(SE_STATUS) & M_ACTIVE, 0);
    se_w(SE_M_IRQ_CLEAR, ~0U);
    se_w(SE_TX_TRANS_LEN, 100);
    se_w(SE_M_CMD0, 1U << 27);
    se_w(SE_M_CMD_CTRL, 1U << 1);
    check("abort", se(SE_M_IRQ_STATUS) & (M_ABORT | M_DONE), M_ABORT | M_DONE);
    check("not active after abort", se(SE_STATUS) & M_ACTIVE, 0);
    se_w(SE_M_IRQ_CLEAR, ~0U);

    /* A command that means nothing, and a FIFO overrun, each raise their error. */
    se_w(SE_M_CMD0, 9U << 27);
    check("illegal command", se(SE_M_IRQ_STATUS) & M_ILLEGAL, M_ILLEGAL);
    check("still idle", se(SE_STATUS) & M_ACTIVE, 0);
    se_w(SE_M_IRQ_CLEAR, ~0U);
    for (int i = 0; i < 17; i++) {
        se_w(SE_TX_FIFO, 0x0a414141);
    }
    check("FIFO full at 16", se(SE_TX_FIFO_STATUS), 16);
    check("write error past 16", se(SE_M_IRQ_STATUS) & M_TX_WR_ERR, M_TX_WR_ERR);
    se_w(SE_TX_TRANS_LEN, 64);
    se_w(SE_M_CMD0, 1U << 27);
    check("drained 64 bytes", se(SE_GP_LENGTH), 64);
    check("FIFO empty", se(SE_TX_FIFO_STATUS), 0);
    se_w(SE_M_IRQ_CLEAR, ~0U);
    console_enable(1);
}

static void test_rx_polled(void)
{
    /* Input sent with no read command stays out of the FIFO. */
    puts_("READY-HOLD\n");
    delay_ms(100);
    check("no input without a read command", se(SE_RX_FIFO_STATUS), 0);
    check("reading an empty FIFO reads 0", se(SE_RX_FIFO), 0);
    check("and raises an error", se(SE_S_IRQ_STATUS) & S_RX_RD_ERR, S_RX_RD_ERR);
    se_w(SE_S_IRQ_CLEAR, ~0U);

    se_w(SE_RX_WATERMARK, 2);
    se_w(SE_S_CMD0, 1U << 27);
    check("read command active", se(SE_STATUS) & S_ACTIVE, S_ACTIVE);
    while (!se(SE_RX_FIFO_STATUS)) {
        cpu_relax();
    }
    rx_len = 0;
    rx_drain();
    check("held input arrives", rx_len, 4);
    check("held bytes", buf[0] == 'h' && buf[1] == 'e' && buf[2] == 'l' && buf[3] == 'd', 1);

    se_w(SE_S_IRQ_CLEAR, ~0U);
    rx_len = 0;
    puts_("READY-POLL\n");
    while (!se(SE_RX_FIFO_STATUS)) {
        cpu_relax();
    }
    check("10 bytes: 3 words, 2 valid in the last",
          se(SE_RX_FIFO_STATUS), (1U << 31) | (2U << 28) | 3);
    check("last-word status", se(SE_S_IRQ_STATUS) & S_LAST, S_LAST);
    check("watermark status", se(SE_S_IRQ_STATUS) & S_WM, S_WM);
    rx_drain();
    check("10 bytes read", rx_len, 10);
    check("first and last byte", buf[0] == 'a' && buf[9] == 'j', 1);
    check("FIFO empty", se(SE_RX_FIFO_STATUS), 0);
    se_w(SE_S_IRQ_CLEAR, ~0U);

    se_w(SE_S_CMD_CTRL, 1U << 2);
    check("read cancel", se(SE_S_IRQ_STATUS) & (S_CANCEL | S_DONE), S_CANCEL | S_DONE);
    check("not active after cancel", se(SE_STATUS) & S_ACTIVE, 0);
    check("control register self-clears", se(SE_S_CMD_CTRL), 0);
    se_w(SE_S_IRQ_CLEAR, ~0U);
    se_w(SE_S_CMD0, 1U << 27);
    se_w(SE_S_CMD_CTRL, 1U << 1);
    check("read abort", se(SE_S_IRQ_STATUS) & (S_ABORT | S_DONE), S_ABORT | S_DONE);
    se_w(SE_S_IRQ_CLEAR, ~0U);
}

static void test_irq_gate(void)
{
    u64 pend = GICD_BASE + 0x200 + (UART_INTID / 32) * 4;
    u32 bit = 1U << (UART_INTID % 32);

    /* The line needs the status, the engine's enable and SE_IRQ_EN together. */
    se_w(SE_M_IRQ_EN, M_ILLEGAL);
    se_w(SE_IRQ_EN, 0);
    se_w(SE_M_CMD0, 9U << 27);
    check("no line without SE_IRQ_EN", RD32(pend) & bit, 0);
    se_w(SE_IRQ_EN, 1 << 3);
    check("no line with only the S engine on", RD32(pend) & bit, 0);
    se_w(SE_IRQ_EN, 1 << 2);
    check("line with the M engine on", RD32(pend) & bit, bit);
    se_w(SE_M_IRQ_CLEAR, ~0U);
    check("line falls on clear", RD32(pend) & bit, 0);
    se_w(SE_M_IRQ_EN, 0);
}

static void test_irq_echo(void)
{
    u64 rd = gic_cpu_init();

    gicd_init();
    spi_setup(UART_INTID, 0);
    (void)rd;

    rx_len = 0;
    se_w(SE_IRQ_EN, (1 << 2) | (1 << 3));
    se_w(SE_RX_WATERMARK, 2);
    se_w(SE_S_IRQ_EN, S_WM | S_LAST);
    se_w(SE_S_CMD0, 1U << 27);
    irqs_on();
    puts_("READY-IRQ\n");
    while (rx_len < BLOCK) {
        __asm__ volatile("wfi");
    }
    check("received by interrupt", rx_len, BLOCK);
    note("interrupts so far", uart_irqs);

    /* The console shares this engine: stay quiet from here until done. */
    puts_("ECHO-START\n");
    console_enable(0);
    tx_len = BLOCK;
    tx_pos = 0;
    tx_done = 0;
    se_w(SE_M_IRQ_CLEAR, ~0U);
    se_w(SE_TX_WATERMARK, 2);
    se_w(SE_TX_TRANS_LEN, BLOCK);
    se_w(SE_M_CMD0, 1U << 27);
    se_w(SE_M_IRQ_EN, M_WM | M_DONE);
    while (!tx_done) {
        __asm__ volatile("wfi");
    }
    irqs_off();
    console_enable(1);
    check("sent by interrupt", se(SE_GP_LENGTH), BLOCK);
    check("no stray interrupt", stray_irqs, 0);
    se_w(SE_S_CMD_CTRL, 1U << 1);
    se_w(SE_IRQ_EN, 0);
}

void probe_main(u64 dtb, u64 x1, u64 x2, u64 x3)
{
    (void)dtb; (void)x1; (void)x2; (void)x3;
    test_identity();
    test_tx_commands();
    test_rx_polled();
    test_irq_gate();
    test_irq_echo();
}
