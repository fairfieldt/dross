/*
 * Step 4: the framebuffer at 0x9d400000 is real RAM and reaches the display.
 * Paints with store pairs and SIMD, which MMIO could not take under HVF, reads
 * back the same way, and test.py compares every pixel of a screendump.
 *
 * Autorefresh is assumed to be running at handoff, from XBL's config and code, not
 * from a register read. The display must follow memory only while it runs.
 */
#include "probe.h"

const char probe_name[] = "scanout";

#define FB 0x9d400000UL
#define WIDTH 1080UL
#define HEIGHT 2340UL
#define STRIDE 4320UL
#define AUTOREFRESH 0x0ae71030UL

static u32 pixel(u64 x, u64 y, u32 alpha, u32 seed)
{
    u32 r = ((x >> 2) + seed) & 0xff;
    u32 g = (y >> 2) & 0xff;
    u32 b = ((x ^ y) + seed) & 0xff;

    return (alpha << 24) | (r << 16) | (g << 8) | b;
}

static void paint(u32 alpha, u32 seed)
{
    for (u64 y = 0; y < HEIGHT; y++) {
        u64 row = FB + y * STRIDE;

        for (u64 x = 0; x < WIDTH; x += 4) {
            u64 a = pixel(x, y, alpha, seed) | ((u64)pixel(x + 1, y, alpha, seed) << 32);
            u64 b = pixel(x + 2, y, alpha, seed) | ((u64)pixel(x + 3, y, alpha, seed) << 32);

            __asm__ volatile("stp %0, %1, [%2]" : : "r"(a), "r"(b), "r"(row + x * 4) : "memory");
        }
    }
}

static void check_pairs(u32 alpha, u32 seed)
{
    u64 bad = 0;

    for (u64 y = 0; y < HEIGHT; y += 97) {
        for (u64 x = 0; x < WIDTH; x += 4) {
            u64 a, b;

            __asm__ volatile("ldp %0, %1, [%2]" : "=r"(a), "=r"(b) :
                             "r"(FB + y * STRIDE + x * 4) : "memory");
            if ((u32)a != pixel(x, y, alpha, seed) || (u32)(b >> 32) != pixel(x + 3, y, alpha, seed)) {
                bad++;
            }
        }
    }
    check("ldp reads back what stp wrote", bad, 0);
}

static void check_simd(void)
{
    u64 out[4];

    SYSREG_W(cpacr_el1, 3UL << 20);
    __asm__ volatile(".arch_extension fp\n"
                     ".arch_extension simd\n"
                     "ldp q0, q1, [%0]\n"
                     "stp q0, q1, [%1]\n"
                     "ldp q2, q3, [%1]\n"
                     "stp q2, q3, [%2]\n"
                     : : "r"(FB), "r"(FB + 64), "r"(out) : "memory");
    check("SIMD pair through the framebuffer", out[0], RD64(FB));
    check("  second register", out[3], RD64(FB + 24));
    SYSREG_W(cpacr_el1, 0);
}

static void wait_for_harness(void)
{
    while (!(RD32(GENI_BASE + SE_RX_FIFO_STATUS) & 0x1ffffff)) {
        cpu_relax();
    }
    (void)RD32(GENI_BASE + SE_RX_FIFO);
}

void probe_main(u64 dtb, u64 x1, u64 x2, u64 x3)
{
    (void)dtb; (void)x1; (void)x2; (void)x3;
    WR32(GENI_BASE + SE_S_CMD0, 1U << 27);

    paint(0xff, 0);
    check_simd();
    paint(0xff, 0);
    check_pairs(0xff, 0);
    puts_("PAINTED-1\n");
    wait_for_harness();

    /* The display must follow new writes, and ignore alpha as the panel would. */
    paint(0x00, 0x40);
    check_pairs(0x00, 0x40);
    puts_("PAINTED-2\n");
    wait_for_harness();

    /* With autorefresh off the panel keeps its last frame. */
    check("autorefresh running at handoff, divider 1", RD32(AUTOREFRESH), 0x80000001);
    WR32(AUTOREFRESH, 1);
    paint(0xff, 0x80);
    puts_("PAINTED-3\n");
    wait_for_harness();

    WR32(AUTOREFRESH, 0x80000001);
    puts_("PAINTED-4\n");
    wait_for_harness();
}
