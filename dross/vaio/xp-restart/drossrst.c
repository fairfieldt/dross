/*
 * DrossRestart: a Windows XP kernel driver for the VAIO PCG-C1MSX that restarts the machine through the chipset's
 * watchdog at the very end of XP's shutdown, in place of XP's own restart.
 *
 * Every restart XP made itself stopped in the BIOS at "0211: Keyboard error, press <F1> to resume" (three of three,
 * 2026-12-12), which leaves a run nobody attends waiting for a hand at the keyboard. Restarts by Dross and by the ALi
 * M7101's watchdog never did. So vaio/xp.py `boot` loads this driver (a service started on demand, never at boot)
 * just before it asks XP to restart. XP then shuts down as always, with its disks flushed and file systems closed;
 * at the last-chance shutdown notification, after all that, this arms the watchdog for a few seconds and waits for
 * it to reset the machine. If the watchdog hasn't acted within 30 seconds, it is stopped again and XP's own restart
 * goes ahead.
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

static PDEVICE_OBJECT device;
static ULONG pmu_slot;

static ULONG pmu_read(ULONG offset) {
    ULONG value = 0;
    HalGetBusDataByOffset(PCIConfiguration, 0, pmu_slot, &value, offset, sizeof value);
    return value;
}

static void pmu_write(ULONG offset, ULONG value) {
    HalSetBusDataByOffset(PCIConfiguration, 0, pmu_slot, &value, offset, sizeof value);
}

static NTSTATUS NTAPI last_chance(PDEVICE_OBJECT object, PIRP irp) {
    (void)object;
    ULONG before = pmu_read(WATCHDOG);
    ULONG armed = (before & ~(COUNT_AND_UNIT | RESET_ENABLE)) | RESET_ENABLE | SECONDS | DELAY_SECONDS;
    DbgPrint("DrossRestart: watchdog 0x%08lx -> 0x%08lx; restarting through it\n", before, armed);
    pmu_write(WATCHDOG, armed);
    for (ULONG ms = 0; ms < WAIT_SECONDS * 1000; ms++)
        KeStallExecutionProcessor(1000);
    /* Still here: the watchdog didn't reset the machine. Stop it, and let XP restart the machine itself. */
    pmu_write(WATCHDOG, armed & ~(COUNT_AND_UNIT | RESET_ENABLE));
    DbgPrint("DrossRestart: the watchdog didn't act in %u s; XP restarts the machine\n", WAIT_SECONDS);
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
