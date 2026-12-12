/*
 * DrossRestart: a Windows XP kernel driver for the VAIO PCG-C1MSX that ends XP's shutdown with a cold start, the
 * machine switched off and on again by its clock's alarm, in place of XP's own restart.
 *
 * Every restart XP made itself stopped in the BIOS at "0211: Keyboard error, press <F1> to resume" (four of four,
 * 2026-12-12), which leaves a run nobody attends waiting for a hand at the keyboard. Restarts by Dross (the keyboard
 * controller's reset line) and by the ALi M7101's watchdog never did. But from XP's shutdown a watchdog restart
 * stopped there too, also after the keyboard had been reset and the stick stopped (this driver's second version), and
 * also after ACPI mode had been handed back to the BIOS (the third: its lights showed XP had left ACPI mode on, and
 * that it was off after). Whatever XP leaves that the BIOS trips on survives every warm restart; power-on clears it.
 *
 * So vaio/xp.py `boot` loads this driver (a service started on demand, never at boot) just before it asks XP to
 * restart. XP then shuts down as always, with its disks flushed and file systems closed; at the last-chance shutdown
 * notification, after all that, this takes the machine with interrupts off: stops the stick's reports and resets
 * the keyboard (as the second version did), sets the clock's alarm a few seconds ahead, enables the alarm as a wake
 * event (PM1 RTC_EN), lights the three lock lights for a camera to see and switches the machine off into ACPI S4.
 * S4, not S5: the FADT says the clock can wake the machine from S4 (its RTC_S4 flag), and from S5 it didn't (the
 * fourth version: the machine went off with the alarm and the wake event set, and stayed off). With no hibernation
 * image anywhere, a wake from S4 is a cold start like any other. The lights say how far it got: Caps Lock that this
 * ran, Num Lock that the alarm took, Scroll Lock that the wake event took. If the machine is still running 3 seconds
 * after the switch-off,
 * the watchdog restarts it (the first version's way); if that hasn't acted within 30 seconds, it is stopped again and
 * XP's own restart goes ahead.
 *
 * The driver does the same at any shutdown while it is loaded, a power-off too: only `boot` loads it, seconds
 * before the restart it asks for. Unloading it (`sc stop DrossRestart`) withdraws the notification.
 *
 * The watchdog is register 0xcc of the M7101 PMU (PCI 10b9:7101) as Linux's alim1535_wdt drives it: bits 0-5 the
 * count, bit 6 counting in seconds, bit 7 in minutes, bit 25 a reset when it runs out. GRUB arms and stops it
 * through the same register (vaio/xp.py's grub.cfg). The ACPI registers are the VAIO's FADT's and DSDT's
 * (acpi/tests/vaio-c1msx).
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

/* ACPI's fixed registers on the VAIO: PM1a status and enable (the event block, 0x8000, 4 bytes) and PM1a control. */
#define PM1_STATUS 0x8000
#define PM1_ENABLE 0x8002
#define PM1_CONTROL 0x8086
#define RTC_EVENT (1u << 10) /* RTC_STS in status, RTC_EN in enable */
#define WAKE_STATUS (1u << 15)
#define SLEEP_TYPE_SHIFT 10
#define SLEEP_TYPE_MASK (7u << SLEEP_TYPE_SHIFT)
#define SLEEP_ENABLE (1u << 13)
#define S4_TYPE 4 /* the DSDT's _S4 */
#define WAKE_AFTER_SECONDS 10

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

static inline ULONG inl(USHORT port) {
    ULONG value;
    __asm__ volatile("inl %1, %0" : "=a"(value) : "Nd"(port));
    return value;
}

static inline void outb(USHORT port, UCHAR value) {
    __asm__ volatile("outb %0, %1" : : "a"(value), "Nd"(port));
}

static inline void outw(USHORT port, USHORT value) {
    __asm__ volatile("outw %0, %1" : : "a"(value), "Nd"(port));
}

static inline void outl(USHORT port, ULONG value) {
    __asm__ volatile("outl %0, %1" : : "a"(value), "Nd"(port));
}

static void stall_ms(ULONG ms) {
    for (ULONG i = 0; i < ms; i++)
        KeStallExecutionProcessor(1000);
}

/* Configuration mechanism 1's address of the PMU's register OFFSET (bus 0). */
static ULONG pmu_address(ULONG offset) {
    PCI_SLOT_NUMBER slot;
    slot.u.AsULONG = pmu_slot;
    return 0x80000000u | slot.u.bits.DeviceNumber << 11 | slot.u.bits.FunctionNumber << 8 | (offset & 0xfc);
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

/* --- The clock --- */

#define CMOS_INDEX 0x70
#define CMOS_DATA 0x71
#define UPDATING 0x80 /* register A */
#define ALARM_ON 0x20 /* register B: alarm interrupt enable */
#define BINARY 0x04   /* register B: binary, not BCD */
#define HOURS_24 0x02 /* register B: 24-hour */
#define PM 0x80       /* in a 12-hour clock's hour */

static UCHAR cmos_read(UCHAR reg) {
    outb(CMOS_INDEX, reg);
    return inb(CMOS_DATA);
}

static void cmos_write(UCHAR reg, UCHAR value) {
    outb(CMOS_INDEX, reg);
    outb(CMOS_DATA, value);
}

static ULONG decode(UCHAR value, int binary) {
    return binary ? value : (value >> 4) * 10u + (value & 15);
}

static UCHAR encode(ULONG value, int binary) {
    return (UCHAR)(binary ? value : (value / 10) << 4 | value % 10);
}

/* Sets the clock's alarm SECONDS ahead of its time, in the clock's own format, and turns the alarm on. Returns
 * whether register B reads back with it on. */
static int set_alarm(ULONG seconds) {
    for (ULONG i = 0; i < 1000 && (cmos_read(0x0a) & UPDATING); i++)
        KeStallExecutionProcessor(10);
    UCHAR format = cmos_read(0x0b);
    int binary = format & BINARY;
    ULONG second = decode(cmos_read(0x00), binary), minute = decode(cmos_read(0x02), binary);
    UCHAR hour_reg = cmos_read(0x04);
    ULONG hour;
    if (format & HOURS_24)
        hour = decode(hour_reg, binary);
    else
        hour = decode(hour_reg & ~PM, binary) % 12 + (hour_reg & PM ? 12 : 0);
    ULONG at = (hour * 3600 + minute * 60 + second + seconds) % 86400;
    ULONG alarm_hour = at / 3600;
    UCHAR hour_out;
    if (format & HOURS_24)
        hour_out = encode(alarm_hour, binary);
    else
        hour_out = encode(alarm_hour % 12 == 0 ? 12 : alarm_hour % 12, binary) | (alarm_hour >= 12 ? PM : 0);
    cmos_write(0x01, encode(at % 60, binary));
    cmos_write(0x03, encode(at / 60 % 60, binary));
    cmos_write(0x05, hour_out);
    cmos_read(0x0c); /* clears the flags already raised */
    cmos_write(0x0b, format | ALARM_ON);
    return (cmos_read(0x0b) & ALARM_ON) != 0;
}

/* --- The end of shutdown --- */

/* The clock's alarm as the wake event, written in ACPI's order: its status cleared, then enabled. Returns whether
 * the enable reads back. */
static int wake_on_alarm(void) {
    outw(PM1_STATUS, RTC_EVENT | WAKE_STATUS); /* write 1 to clear */
    outw(PM1_ENABLE, inw(PM1_ENABLE) | RTC_EVENT);
    return (inw(PM1_ENABLE) & RTC_EVENT) != 0;
}

static void switch_off(void) {
    USHORT kept = inw(PM1_CONTROL) & ~(SLEEP_TYPE_MASK | SLEEP_ENABLE);
    outw(PM1_CONTROL, kept | S4_TYPE << SLEEP_TYPE_SHIFT);
    outw(PM1_CONTROL, kept | S4_TYPE << SLEEP_TYPE_SHIFT | SLEEP_ENABLE);
}

static NTSTATUS NTAPI last_chance(PDEVICE_OBJECT object, PIRP irp) {
    (void)object;
    __asm__ volatile("cli");
    quiet_keyboard_and_stick();
    int alarm = set_alarm(WAKE_AFTER_SECONDS);
    int wake = wake_on_alarm();
    lights(4 | (alarm ? 2 : 0) | (wake ? 1 : 0));
    stall_ms(1500); /* the lights, long enough for a camera at 2 frames a second */
    switch_off();
    stall_ms(3000);
    /* Still running: the switch-off didn't take. The watchdog restarts the machine instead. */
    outl(0xcf8, pmu_address(WATCHDOG));
    ULONG before = inl(0xcfc);
    ULONG armed = (before & ~(COUNT_AND_UNIT | RESET_ENABLE)) | RESET_ENABLE | SECONDS | DELAY_SECONDS;
    outl(0xcf8, pmu_address(WATCHDOG));
    outl(0xcfc, armed);
    stall_ms(WAIT_SECONDS * 1000);
    /* Still here: the watchdog didn't reset the machine. Stop it, and let XP restart the machine itself. */
    outl(0xcf8, pmu_address(WATCHDOG));
    outl(0xcfc, armed & ~(COUNT_AND_UNIT | RESET_ENABLE));
    __asm__ volatile("sti");
    DbgPrint("DrossRestart: neither the switch-off nor the watchdog acted; XP restarts the machine\n");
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
