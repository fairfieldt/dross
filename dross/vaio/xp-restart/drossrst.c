/*
 * DrossRestart: a Windows XP kernel driver for the VAIO PCG-C1MSX that restarts the machine through the chipset's
 * watchdog at the very end of XP's shutdown, in place of XP's own restart.
 *
 * Every restart XP made itself stopped in the BIOS at "0211: Keyboard error, press <F1> to resume" (four of four,
 * 2026-12-12), which leaves a run nobody attends waiting for a hand at the keyboard. Restarts by Dross and by the ALi
 * M7101's watchdog never did. A watchdog restart from XP's shutdown did too (this driver's first version), and so
 * did one after the keyboard had been reset and the stick stopped (the second: its lights showed both done). What
 * XP leaves and Dross doesn't is ACPI mode: XP takes power management from the BIOS (ACPI_ENABLE to the SMI command
 * port) and a restart doesn't give it back, so the BIOS's POST runs with SCI_EN still set; Dross never asks for it.
 * So vaio/xp.py `boot` loads this driver (a service started on demand, never at boot) just before it asks XP to
 * restart. XP then shuts down as always, with its disks flushed and file systems closed; at the last-chance shutdown
 * notification, after all that, this takes the keyboard controller with interrupts off, stops the stick's reports,
 * resets the keyboard as the BIOS does at power-on, hands power management back to the BIOS (ACPI_DISABLE, as the
 * FADT gives it), lights the three lock lights for a camera to see, arms the watchdog for a few seconds and waits
 * for it to reset the machine. The lights say what it found: Caps Lock that this ran, Num Lock that SCI_EN was set
 * (XP had ACPI mode), Scroll Lock that it was clear after the hand-back. If the watchdog hasn't acted within 30
 * seconds, it is stopped again and XP's own restart goes ahead.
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
/* From the VAIO's FADT (acpi/tests/vaio-c1msx/FACP): the SMI command port, its value that hands ACPI mode back, and
 * PM1a control, whose bit 0 (SCI_EN) says ACPI mode is on. */
#define SMI_COMMAND 0xb1
#define ACPI_DISABLE 0xf1
#define PM1A_CONTROL 0x8086
#define SCI_EN 1
#define WAIT_SECONDS 30

static PDEVICE_OBJECT device;
static ULONG pmu_slot;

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

static inline USHORT inw(USHORT port) {
    USHORT value;
    __asm__ volatile("inw %1, %0" : "=a"(value) : "Nd"(port));
    return value;
}

static inline void outb(USHORT port, UCHAR value) {
    __asm__ volatile("outb %0, %1" : : "a"(value), "Nd"(port));
}

static inline ULONG inl(USHORT port) {
    ULONG value;
    __asm__ volatile("inl %1, %0" : "=a"(value) : "Nd"(port));
    return value;
}

static inline void outl(USHORT port, ULONG value) {
    __asm__ volatile("outl %0, %1" : : "a"(value), "Nd"(port));
}

/* Configuration mechanism 1's address of the PMU's register OFFSET (bus 0). */
static ULONG pmu_address(ULONG offset) {
    PCI_SLOT_NUMBER slot;
    slot.u.AsULONG = pmu_slot;
    return 0x80000000u | slot.u.bits.DeviceNumber << 11 | slot.u.bits.FunctionNumber << 8 | (offset & 0xfc);
}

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

/* Gives power management back to the BIOS, as ACPI says an OS leaving ACPI mode does, waiting up to 3 s for SCI_EN
 * to clear. Returns the lock lights that report it (Num: SCI_EN was set; Scroll: it is clear now). */
static UCHAR leave_acpi_mode(void) {
    UCHAR lights = 0;
    if (inw(PM1A_CONTROL) & SCI_EN) {
        lights |= 2;
        outb(SMI_COMMAND, ACPI_DISABLE);
        for (ULONG ms = 0; ms < 3000 && (inw(PM1A_CONTROL) & SCI_EN); ms++)
            KeStallExecutionProcessor(1000);
    }
    if (!(inw(PM1A_CONTROL) & SCI_EN))
        lights |= 1;
    return lights;
}

static NTSTATUS NTAPI last_chance(PDEVICE_OBJECT object, PIRP irp) {
    (void)object;
    __asm__ volatile("cli");
    quiet_keyboard_and_stick();
    UCHAR lights = 4 | leave_acpi_mode();
    if (send(0, 0xed))
        send(0, lights);
    for (ULONG ms = 0; ms < 1500; ms++) /* the lights, long enough for a camera at 2 frames a second */
        KeStallExecutionProcessor(1000);
    outl(0xcf8, pmu_address(WATCHDOG));
    ULONG before = inl(0xcfc);
    ULONG armed = (before & ~(COUNT_AND_UNIT | RESET_ENABLE)) | RESET_ENABLE | SECONDS | DELAY_SECONDS;
    outl(0xcf8, pmu_address(WATCHDOG));
    outl(0xcfc, armed);
    for (ULONG ms = 0; ms < WAIT_SECONDS * 1000; ms++)
        KeStallExecutionProcessor(1000);
    /* Still here: the watchdog didn't reset the machine. Stop it, and let XP restart the machine itself. */
    outl(0xcf8, pmu_address(WATCHDOG));
    outl(0xcfc, armed & ~(COUNT_AND_UNIT | RESET_ENABLE));
    __asm__ volatile("sti");
    DbgPrint("DrossRestart: lights %u; the watchdog didn't act in %u s; XP restarts the machine\n", lights,
             WAIT_SECONDS);
    irp->IoStatus.Status = STATUS_SUCCESS;
    irp->IoStatus.Information = 0;
    IoCompleteRequest(irp, IO_NO_INCREMENT);
    return STATUS_SUCCESS;
}

static void NTAPI unload(PDRIVER_OBJECT driver) {
    (void)driver;
    IoUnregisterShutdownNotification(device);
    IoDeleteDevice(device);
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
    NTSTATUS status = IoCreateDevice(driver, 0, NULL, FILE_DEVICE_UNKNOWN, 0, FALSE, &device);
    if (!NT_SUCCESS(status))
        return status;
    driver->MajorFunction[IRP_MJ_SHUTDOWN] = last_chance;
    status = IoRegisterLastChanceShutdownNotification(device);
    if (!NT_SUCCESS(status)) {
        IoDeleteDevice(device);
        return status;
    }
    driver->DriverUnload = unload;
    DbgPrint("DrossRestart: loaded; the PMU is slot 0x%lx, its watchdog reads 0x%08lx\n", pmu_slot,
             pmu_read(WATCHDOG));
    return STATUS_SUCCESS;
}
