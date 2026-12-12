/*
 * DrossRestart: a Windows XP kernel driver for the VAIO PCG-C1MSX that ends XP's shutdown with a restart the BIOS
 * gets through without a hand at the keyboard, in place of XP's own.
 *
 * Every restart after XP had run stopped in the BIOS at "0211: Keyboard error, press <F1> to resume" (each of six
 * on 2026-12-12), which leaves a run nobody attends waiting for a hand. Restarts by Dross (the keyboard
 * controller's reset line) and by the ALi M7101's watchdog from Dross never did, and neither did power-on. From XP's
 * shutdown the watchdog's restart stopped there too, also with the keyboard reset and the stick stopped first (this
 * driver's second version), also with ACPI mode handed back to the BIOS (the third), and a switch-off into S5 with
 * the clock's alarm set didn't wake (the fourth; S4, the fifth, was never run). What XP leaves survives a warm restart.
 *
 * DrossProbe (drossprb.c) measured XP's side: no Simple Boot Flag table (so no flag the BIOS could read), and both
 * ALi M5237 USB controllers running and owned by XP (OHCI HcControl 0xbc: operational, interrupts routed to the OS,
 * not to the BIOS's SMI handler), where every run of Dross that restarted cleanly had left them as the BIOS had them.
 * The BIOS's keyboard is emulated through those controllers (vaio/HARDWARE.md's quirk 2: its legacy registers at
 * 0x100 showed its last emulated answer, 0x55). Both also have PCI power management (version 1.1, D0 and D3 only),
 * and XP may well leave them in D3 at shutdown, which a warm restart doesn't end and in which their registers don't
 * answer. So this version puts both controllers back as power-on leaves them before the watchdog's restart: awake
 * (D0, with the configuration the BIOS gave them, which waking from D3 loses), interrupts off, a software reset, then
 * HcControl 0 (USBRESET, interrupts routed to the OS's side as at power-on, which is what the BIOS takes them from).
 *
 * vaio/xp.py `boot` loads this driver (a service started on demand, never at boot) just before it asks XP to
 * restart. XP then shuts down as always, disks flushed and file systems closed; at the last-chance shutdown
 * notification, after all that, this takes the machine with interrupts off: stops the stick's reports and resets the
 * keyboard (as the second version did), and shows on the lock lights, 1.5 s each, Num Lock for 00:0f.0 and Scroll
 * Lock for 00:14.0, with Caps Lock marking the steps: first (Caps on) which controllers it found asleep (not D0);
 * then (Caps off) which, awake, were running; then (Caps on) which read back reset. Then it arms the watchdog for
 * 3 s. If that hasn't restarted the machine within 30 s, the watchdog is stopped again and XP's own restart goes ahead.
 *
 * The driver does the same at any shutdown while it is loaded, a power-off too: only `boot` loads it, seconds
 * before the restart it asks for. Unloading it (`sc stop DrossRestart`) withdraws the notification.
 *
 * The watchdog is register 0xcc of the M7101 PMU (PCI 10b9:7101) as Linux's alim1535_wdt drives it: bits 0-5 the
 * count, bit 6 counting in seconds, bit 7 in minutes, bit 25 a reset when it runs out. GRUB arms and stops it
 * through the same register (vaio/xp.py's grub.cfg).
 *
 * Build: vaio/xp-restart/build.sh (mingw-w64's i686 compiler and its DDK headers).
 */
#include <ntddk.h>

#define PMU_ID 0x710110b9u /* device 7101, vendor 10b9 (ALi), as configuration space's first dword reads */
#define WATCHDOG 0xcc
#define COUNT_AND_UNIT 0xffu
#define SECONDS (1u << 6)
#define RESET_ENABLE (1u << 25)
#define DELAY_SECONDS 3
#define WAIT_SECONDS 30

#define OHCI_ID 0x523710b9u /* ALi M5237 */
#define MAX_OHCI 2
#define HC_CONTROL 0x04
#define HC_COMMAND_STATUS 0x08
#define HC_INTERRUPT_STATUS 0x0c
#define HC_INTERRUPT_DISABLE 0x14
#define HOST_CONTROLLER_RESET 1u
#define STATE_MASK (3u << 6)
#define OPERATIONAL (2u << 6)
#define POWER_STATE_MASK 3u /* PMCSR's bits 0-1: 0 is D0 */

static PDEVICE_OBJECT device;
static ULONG pmu_slot;
static ULONG ohcis;
/* Each controller as found at load: its registers (mapped then: no mapping can be made with interrupts off), its
 * slot, its power management control register's offset (0: none) and the configuration the BIOS gave it. */
static struct {
    PUCHAR regs;
    ULONG slot;
    ULONG power;
    ULONG command, timers, bar, interrupt; /* configuration dwords 0x04, 0x0c, 0x10, 0x3c */
} ohci[MAX_OHCI];

static ULONG pmu_read(ULONG offset) {
    ULONG value = 0;
    HalGetBusDataByOffset(PCIConfiguration, 0, pmu_slot, &value, offset, sizeof value);
    return value;
}

/* With interrupts off at the end of shutdown, the ports themselves: no HAL lock or IRQL change in between. */
static inline UCHAR inb(USHORT port) {
    UCHAR value;
    __asm__ volatile("inb %1, %0" : "=a"(value) : "Nd"(port));
    return value;
}

static inline ULONG inl(USHORT port) {
    ULONG value;
    __asm__ volatile("inl %1, %0" : "=a"(value) : "Nd"(port));
    return value;
}

static inline void outb(USHORT port, UCHAR value) {
    __asm__ volatile("outb %0, %1" : : "a"(value), "Nd"(port));
}

static inline void outl(USHORT port, ULONG value) {
    __asm__ volatile("outl %0, %1" : : "a"(value), "Nd"(port));
}

static void stall_ms(ULONG ms) {
    for (ULONG i = 0; i < ms; i++)
        KeStallExecutionProcessor(1000);
}

/* Configuration mechanism 1's address of register OFFSET of the function in SLOT (bus 0). */
static ULONG config_address(ULONG slot_number, ULONG offset) {
    PCI_SLOT_NUMBER slot;
    slot.u.AsULONG = slot_number;
    return 0x80000000u | slot.u.bits.DeviceNumber << 11 | slot.u.bits.FunctionNumber << 8 | (offset & 0xfc);
}

static ULONG config_read(ULONG slot, ULONG offset) {
    outl(0xcf8, config_address(slot, offset));
    return inl(0xcfc);
}

static void config_write(ULONG slot, ULONG offset, ULONG value) {
    outl(0xcf8, config_address(slot, offset));
    outl(0xcfc, value);
}

/* --- The keyboard controller --- */

#define KBC_DATA 0x60
#define KBC_STATUS 0x64
#define OUTPUT_FULL 1
#define INPUT_FULL 2
#define ACK 0xfa

static int kbc_writable(void) {
    for (ULONG i = 0; i < 20000; i++) { /* 200 ms */
        if (!(inb(KBC_STATUS) & INPUT_FULL))
            return 1;
        KeStallExecutionProcessor(10);
    }
    return 0;
}

static int kbc_read(UCHAR *byte, ULONG ms) {
    for (ULONG i = 0; i < ms * 100; i++) {
        if (inb(KBC_STATUS) & OUTPUT_FULL) {
            *byte = inb(KBC_DATA);
            return 1;
        }
        KeStallExecutionProcessor(10);
    }
    return 0;
}

/* Reads and drops whatever is waiting, until 20 ms pass with nothing. */
static void kbc_drain(void) {
    UCHAR byte;
    for (ULONG i = 0; i < 64 && kbc_read(&byte, 20); i++) {
    }
}

/* Sends BYTE to the keyboard, or with STICK to the stick (the controller's 0xd4 first), and waits for its
 * acknowledgement past any report bytes still arriving. */
static int send(int stick, UCHAR byte) {
    if (stick) {
        if (!kbc_writable())
            return 0;
        outb(KBC_STATUS, 0xd4);
    }
    if (!kbc_writable())
        return 0;
    outb(KBC_DATA, byte);
    UCHAR answer;
    for (ULONG i = 0; i < 16; i++) {
        if (!kbc_read(&answer, 100))
            return 0;
        if (answer == ACK)
            return 1;
        if (answer == 0xfe || answer == 0xfc)
            return 0;
    }
    return 0;
}

/* The keyboard and stick as the BIOS finds them at power-on, as far as a command can put them there. */
static void quiet_keyboard_and_stick(void) {
    kbc_drain();
    send(1, 0xf5);
    kbc_drain();
    UCHAR passed = 0;
    if (send(0, 0xff))
        kbc_read(&passed, 1000);
    kbc_drain();
}

static void lights(UCHAR which) {
    if (send(0, 0xed))
        send(0, which);
}

/* --- The USB controllers --- */

static ULONG hc_read(PUCHAR regs, ULONG offset) {
    return READ_REGISTER_ULONG((PULONG)(regs + offset));
}

static void hc_write(PUCHAR regs, ULONG offset, ULONG value) {
    WRITE_REGISTER_ULONG((PULONG)(regs + offset), value);
}

/* The light (Num Lock, Scroll Lock) for controller I, 00:0f.0 first. */
static UCHAR light(ULONG i) {
    return i == 0 ? 2 : 1;
}

/* Whether controller I is in a power state other than D0. */
static int asleep(ULONG i) {
    return ohci[i].power && (config_read(ohci[i].slot, ohci[i].power) & POWER_STATE_MASK);
}

/* Wakes controller I into D0 and gives it back the configuration it had at load: from D3 it comes back with none. */
static void wake(ULONG i) {
    ULONG control = config_read(ohci[i].slot, ohci[i].power);
    config_write(ohci[i].slot, ohci[i].power, control & ~POWER_STATE_MASK);
    stall_ms(10); /* D3 to D0, PCI power management's recovery time */
    config_write(ohci[i].slot, 0x10, ohci[i].bar);
    config_write(ohci[i].slot, 0x0c, ohci[i].timers);
    config_write(ohci[i].slot, 0x3c, ohci[i].interrupt);
    config_write(ohci[i].slot, 0x04, ohci[i].command & 0xffffu);
}

/* Puts the controller at REGS as power-on leaves it; returns whether it reads back so. */
static int reset_controller(PUCHAR regs) {
    hc_write(regs, HC_INTERRUPT_DISABLE, 0xffffffffu);
    hc_write(regs, HC_CONTROL, 0); /* the schedule stops; the ports are reset */
    hc_write(regs, HC_COMMAND_STATUS, HOST_CONTROLLER_RESET);
    for (ULONG i = 0; i < 1000 && (hc_read(regs, HC_COMMAND_STATUS) & HOST_CONTROLLER_RESET); i++)
        KeStallExecutionProcessor(1); /* 10 us at most, says OHCI */
    /* The software reset leaves the controller suspended and its interrupt routing as it was: power-on's is USBRESET
     * with routing to the OS. */
    hc_write(regs, HC_CONTROL, 0);
    hc_write(regs, HC_INTERRUPT_STATUS, 0xffffffffu);
    return hc_read(regs, HC_CONTROL) == 0 && !(hc_read(regs, HC_COMMAND_STATUS) & HOST_CONTROLLER_RESET);
}

/* --- The end of shutdown --- */

static NTSTATUS NTAPI last_chance(PDEVICE_OBJECT object, PIRP irp) {
    (void)object;
    __asm__ volatile("cli");
    quiet_keyboard_and_stick();
    UCHAR sleeping = 0, running = 0, reset = 0;
    for (ULONG i = 0; i < ohcis; i++) {
        if (asleep(i)) {
            sleeping |= light(i);
            wake(i);
        }
    }
    lights(4 | sleeping);
    stall_ms(1500); /* long enough for a camera at 2 frames a second */
    for (ULONG i = 0; i < ohcis; i++)
        if ((hc_read(ohci[i].regs, HC_CONTROL) & STATE_MASK) == OPERATIONAL)
            running |= light(i);
    lights(running);
    stall_ms(1500);
    for (ULONG i = 0; i < ohcis; i++)
        if (reset_controller(ohci[i].regs))
            reset |= light(i);
    lights(4 | reset);
    stall_ms(1500);
    ULONG before = config_read(pmu_slot, WATCHDOG);
    ULONG armed = (before & ~(COUNT_AND_UNIT | RESET_ENABLE)) | RESET_ENABLE | SECONDS | DELAY_SECONDS;
    config_write(pmu_slot, WATCHDOG, armed);
    stall_ms(WAIT_SECONDS * 1000);
    /* Still here: the watchdog didn't reset the machine. Stop it, and let XP restart the machine itself. */
    config_write(pmu_slot, WATCHDOG, armed & ~(COUNT_AND_UNIT | RESET_ENABLE));
    __asm__ volatile("sti");
    DbgPrint("DrossRestart: the watchdog didn't act in %u s; XP restarts the machine\n", WAIT_SECONDS);
    irp->IoStatus.Status = STATUS_SUCCESS;
    irp->IoStatus.Information = 0;
    IoCompleteRequest(irp, IO_NO_INCREMENT);
    return STATUS_SUCCESS;
}

static void unmap_controllers(void) {
    for (ULONG i = 0; i < ohcis; i++)
        MmUnmapIoSpace(ohci[i].regs, 0x1000);
    ohcis = 0;
}

static void NTAPI unload(PDRIVER_OBJECT driver) {
    (void)driver;
    IoUnregisterShutdownNotification(device);
    IoDeleteDevice(device);
    unmap_controllers();
}

static ULONG config_dword(ULONG slot, ULONG offset) {
    ULONG value = 0;
    HalGetBusDataByOffset(PCIConfiguration, 0, slot, &value, offset, sizeof value);
    return value;
}

/* The offset of the power management control register of the function in SLOT, or 0 if it has none. */
static ULONG power_register(ULONG slot) {
    if (!(config_dword(slot, 0x04) >> 16 & 0x10)) /* status: no capability list */
        return 0;
    ULONG at = config_dword(slot, 0x34) & 0xfc;
    for (ULONG steps = 0; at && steps < 48; steps++) {
        ULONG header = config_dword(slot, at);
        if ((header & 0xff) == 1) /* power management */
            return at + 4;
        at = header >> 8 & 0xfc;
    }
    return 0;
}

/* Maps the registers of each M5237 on bus 0, in slot order, and keeps its configuration. */
static void map_controllers(void) {
    for (ULONG dev = 0; dev < PCI_MAX_DEVICES && ohcis < MAX_OHCI; dev++) {
        PCI_SLOT_NUMBER slot;
        slot.u.AsULONG = 0;
        slot.u.bits.DeviceNumber = dev;
        ULONG bar = config_dword(slot.u.AsULONG, 0x10);
        if (config_dword(slot.u.AsULONG, 0) != OHCI_ID || !(bar & ~0xfffu))
            continue;
        PHYSICAL_ADDRESS at;
        at.QuadPart = bar & ~0xfffu;
        PUCHAR regs = MmMapIoSpace(at, 0x1000, MmNonCached);
        if (!regs)
            continue;
        ohci[ohcis].regs = regs;
        ohci[ohcis].slot = slot.u.AsULONG;
        ohci[ohcis].power = power_register(slot.u.AsULONG);
        ohci[ohcis].command = config_dword(slot.u.AsULONG, 0x04);
        ohci[ohcis].timers = config_dword(slot.u.AsULONG, 0x0c);
        ohci[ohcis].bar = bar;
        ohci[ohcis].interrupt = config_dword(slot.u.AsULONG, 0x3c);
        ohcis++;
    }
}

/* The PMU's slot on bus 0, or ~0 if no function there is a 10b9:7101. */
static ULONG find_pmu(void) {
    for (ULONG dev = 0; dev < PCI_MAX_DEVICES; dev++) {
        for (ULONG fn = 0; fn < PCI_MAX_FUNCTION; fn++) {
            PCI_SLOT_NUMBER slot;
            slot.u.AsULONG = 0;
            slot.u.bits.DeviceNumber = dev;
            slot.u.bits.FunctionNumber = fn;
            ULONG id = 0;
            if (HalGetBusDataByOffset(PCIConfiguration, 0, slot.u.AsULONG, &id, 0, sizeof id) == sizeof id
                && id == PMU_ID)
                return slot.u.AsULONG;
        }
    }
    return ~0u;
}

NTSTATUS NTAPI DriverEntry(PDRIVER_OBJECT driver, PUNICODE_STRING registry) {
    (void)registry;
    pmu_slot = find_pmu();
    if (pmu_slot == ~0u) {
        DbgPrint("DrossRestart: no ALi M7101 (10b9:7101) on bus 0; not loading\n");
        return STATUS_NO_SUCH_DEVICE;
    }
    map_controllers();
    NTSTATUS status = IoCreateDevice(driver, 0, NULL, FILE_DEVICE_UNKNOWN, 0, FALSE, &device);
    if (!NT_SUCCESS(status)) {
        unmap_controllers();
        return status;
    }
    driver->MajorFunction[IRP_MJ_SHUTDOWN] = last_chance;
    status = IoRegisterLastChanceShutdownNotification(device);
    if (!NT_SUCCESS(status)) {
        IoDeleteDevice(device);
        unmap_controllers();
        return status;
    }
    driver->DriverUnload = unload;
    DbgPrint("DrossRestart: loaded; the PMU is slot 0x%lx, its watchdog reads 0x%08lx; %lu USB controllers\n",
             pmu_slot, pmu_read(WATCHDOG), ohcis);
    return STATUS_SUCCESS;
}
