/*
 * Step 5: no-map windows. test.py writes a list of accesses into the initrd, and
 * this performs them in order. Each one either works or stops QEMU, and test.py
 * knows which to expect.
 */
#include "probe.h"

const char probe_name[] = "trap";

/* ABL puts the ramdisk this far above the DTB, whatever the ramdisk's size. */
#define RAMDISK_ABOVE_DTB 0x201000UL

enum {
    OP_END, OP_R8, OP_R16, OP_R32, OP_R64, OP_W8, OP_W16, OP_W32, OP_W64,
    OP_LDP, OP_STP, OP_LDPQ, OP_STPQ, OP_EXEC, OP_DC_CIVAC, OP_RW32,
};

static void run_op(u64 op, u64 a)
{
    u64 x = 0, y = 0;
    u32 w;

    switch (op) {
    case OP_R8:
        __asm__ volatile("ldrb %w0, [%1]" : "=r"(w) : "r"(a));
        break;
    case OP_R16:
        __asm__ volatile("ldrh %w0, [%1]" : "=r"(w) : "r"(a));
        break;
    case OP_R32:
        __asm__ volatile("ldr %w0, [%1]" : "=r"(w) : "r"(a));
        break;
    case OP_R64:
        __asm__ volatile("ldr %0, [%1]" : "=r"(x) : "r"(a));
        break;
    case OP_W8:
        __asm__ volatile("strb wzr, [%0]" : : "r"(a));
        break;
    case OP_W16:
        __asm__ volatile("strh wzr, [%0]" : : "r"(a));
        break;
    case OP_W32:
        __asm__ volatile("str wzr, [%0]" : : "r"(a));
        break;
    case OP_W64:
        __asm__ volatile("str xzr, [%0]" : : "r"(a));
        break;
    case OP_LDP:
        __asm__ volatile("ldp %0, %1, [%2]" : "=r"(x), "=r"(y) : "r"(a));
        break;
    case OP_STP:
        __asm__ volatile("stp xzr, xzr, [%0]" : : "r"(a));
        break;
    case OP_LDPQ:
        SYSREG_W(cpacr_el1, 3UL << 20);
        __asm__ volatile(".arch_extension fp\n.arch_extension simd\nldp q0, q1, [%0]" : : "r"(a));
        break;
    case OP_STPQ:
        SYSREG_W(cpacr_el1, 3UL << 20);
        __asm__ volatile(".arch_extension fp\n.arch_extension simd\nstp q0, q1, [%0]" : : "r"(a));
        break;
    case OP_EXEC:
        ((void (*)(void))a)();
        break;
    case OP_DC_CIVAC:
        __asm__ volatile("dc civac, %0" : : "r"(a));
        break;
    case OP_RW32:
        /* Real RAM keeps what is written, a window or a hole would not. */
        WR32(a, 0x5a5a0000 | (a >> 4));
        check("RAM keeps a write", RD32(a), 0x5a5a0000 | (a >> 4));
        break;
    }
}

void probe_main(u64 dtb, u64 x1, u64 x2, u64 x3)
{
    (void)x1; (void)x2; (void)x3;
    for (u64 p = dtb + RAMDISK_ABOVE_DTB; RD64(p); p += 16) {
        u64 op = RD64(p);
        u64 addr = RD64(p + 8);

        puts_("op ");
        putu(op);
        puts_(" at ");
        putx(addr);
        puts_("\n");
        run_op(op, addr);
    }
}
