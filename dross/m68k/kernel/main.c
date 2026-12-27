#include "kernel.h"
#include "q800-abi.h"

extern void enable_mmu(uint32_t supervisor, uint32_t user);
extern _Noreturn void enter_user(uint32_t pc, uint32_t usp);
extern _Noreturn void halt(void);
extern char __writable[], _start[];

static uint32_t user_root;

_Noreturn void fail(const char *message)
{
    print("Dross/m68k: KERNEL PANIC: ");
    print(message);
    print("\n");
    halt();
}

_Noreturn void kernel_main(uint32_t records)
{
    serial_init();
    print("Dross/m68k: QEMU Quadra 800 (68040)\nDROSS_SOURCE_SHA=" DROSS_SOURCE_SHA "\n");
    struct boot boot;
    if (!quadra_boot(records, &boot)) fail("invalid q800 bootinfo or missing initrd");
    frames_init(records + PAGE, &boot);
    uint32_t supervisor = frame_alloc();
    for (uint32_t addr = PAGE; addr < boot.ram_end; addr += PAGE) {
        bool write = addr < (uint32_t)_start || addr >= (uint32_t)__writable;
        if (!map(supervisor, addr, addr, false, write)) fail("supervisor map");
    }
    uint32_t serial_page = SCC & ~(PAGE - 1);
    if (!map(supervisor, serial_page, serial_page, false, true)) fail("SCC map");

    user_root = frame_alloc();
    uint32_t entry = load_task((const uint8_t *)boot.initrd, boot.initrd_len, user_root);
    if (!entry) fail("invalid boot-task ELF");
    enable_mmu(supervisor, user_root);
    print("Dross/m68k: MMU on; entering user mode at ");
    hex(entry);
    print("\n");
    enter_user(entry, STACK_TOP);
}

// d0 = syscall number/result, d1..d3 = args. The saved SR follows movem.
int32_t syscall(const uint32_t *regs)
{
    if (regs[15] & 0x20000000) fail("supervisor trap #0");
    switch (regs[0]) {
    case DROSS_LOG: {
        uint32_t va = regs[1], count = regs[2];
        if (count > PAGE || va + count < va) return DROSS_INVALID_ARGS;
        for (uint32_t i = 0; i < count; ++i)
            if (!user_byte(user_root, va + i)) return DROSS_ACCESS_DENIED;
        for (uint32_t i = 0; i < count; ++i)
            serial_put(*(const uint8_t *)user_byte(user_root, va + i));
        return 0;
    }
    case Q800_CONSOLE_GETC:
        return serial_get();
    case DROSS_PROCESS_EXIT:
        print("Dross/m68k: boot task exited (");
        hex(regs[1]);
        print(")\n");
        halt();
    default:
        return DROSS_BAD_SYSCALL;
    }
}

_Noreturn void fault(const uint8_t *frame)
{
    print(frame[0] & 0x20 ? "Dross/m68k: kernel fault" : "Dross/m68k: user fault");
    print(" vector=");
    hex((be16(frame + 6) & 0x0fff) >> 2);
    print(" pc=");
    hex(be32(frame + 2));
    print("\n");
    halt();
}
