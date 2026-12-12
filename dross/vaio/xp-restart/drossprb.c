/*
 * DrossProbe: a Windows XP kernel driver for the VAIO PCG-C1MSX that reads, and only reads, the machine state a
 * restart could carry from XP into the BIOS, and writes it into its own service key for vaio/xp.py `probe` to
 * export. It exists to measure the cause of "0211: Keyboard error" in the BIOS after every restart from XP (see
 * drossrst.c) instead of guessing it.
 *
 * At load it records, each as a REG_BINARY value of HKLM\SYSTEM\CurrentControlSet\Services\DrossProbe:
 *   Rsdp    the ACPI root pointer, found in F0000-FFFFF (not E0000-EFFFF, where the specification also lets it
 *           be: the BIOS parks the second USB controller's registers at E0000, vaio/HARDWARE.md's quirk 4)
 *   Tables  the first 64 bytes (or fewer: the table's length) of every table the RSDT lists, one after another;
 *           the DSDT, FACP and FACS are also in XP's registry, the rest (a Simple Boot Flag table, say) are not
 *   Cmos    the clock's 128 bytes, through the HAL (its lock, its index port use)
 *   Pci     for each function present on buses 0 and 1: its bus, its slot (a PCI_SLOT_NUMBER) and its 256 bytes of
 *           configuration space
 *   Ohci    for each ALi M5237 (10b9:5237): its slot, then its operational registers 0x00-0x5c and 0x100-0x10c
 *   Ports   the keyboard controller's status (0x64), PM1 status, enable and control (0x8000, 0x8002, 0x8086), and
 *           GPE0's 16 bytes (0x8018)
 *   Bda     the BIOS data area, physical 0x400-0x4ff (the warm-boot flag a restart leaves for POST is at 0x472)
 *   Ebda    the first 1 KB of the extended BIOS data area, at the segment the BIOS data area's 0x40e gives
 * then stays loaded doing nothing until `sc stop DrossProbe`. It writes no register anywhere: the clock's index port
 * is the HAL's, the PCI reads are the HAL's, the rest are reads of status and memory-mapped registers.
 *
 * Build: vaio/xp-restart/build.sh.
 */
#include <ntddk.h>

#define OHCI_ID 0x523710b9u
#define MAX_RECORD 8192

static UCHAR record[MAX_RECORD];
static WCHAR key[512];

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

static void save(PCWSTR name, const void *data, ULONG length) {
    NTSTATUS status = RtlWriteRegistryValue(RTL_REGISTRY_ABSOLUTE, key, name, REG_BINARY, (PVOID)data, length);
    if (!NT_SUCCESS(status))
        DbgPrint("DrossProbe: writing %ws failed: 0x%08lx\n", name, status);
}

/* Copies LENGTH bytes of physical memory at ADDRESS into OUT, or returns 0 if it can't be mapped. */
static int physical(ULONG address, void *out, ULONG length) {
    PHYSICAL_ADDRESS at;
    at.QuadPart = address;
    PUCHAR mapped = MmMapIoSpace(at, length, MmNonCached);
    if (!mapped)
        return 0;
    for (ULONG i = 0; i < length; i++)
        ((PUCHAR)out)[i] = READ_REGISTER_UCHAR(mapped + i);
    MmUnmapIoSpace(mapped, length);
    return 1;
}

static ULONG dword(const UCHAR *bytes) {
    return bytes[0] | bytes[1] << 8 | bytes[2] << 16 | (ULONG)bytes[3] << 24;
}

static void probe_acpi(void) {
    static UCHAR bios[0x10000];
    if (!physical(0xf0000, bios, sizeof bios))
        return;
    ULONG rsdp = ~0u;
    for (ULONG at = 0; at + 20 <= sizeof bios; at += 16) {
        if (RtlCompareMemory(bios + at, "RSD PTR ", 8) != 8)
            continue;
        UCHAR sum = 0;
        for (ULONG i = 0; i < 20; i++)
            sum += bios[at + i];
        if (sum == 0) {
            rsdp = at;
            break;
        }
    }
    if (rsdp == ~0u) {
        DbgPrint("DrossProbe: no ACPI root pointer in F0000-FFFFF\n");
        return;
    }
    save(L"Rsdp", bios + rsdp, 20);
    ULONG rsdt_at = dword(bios + rsdp + 16);
    UCHAR header[36];
    if (!physical(rsdt_at, header, sizeof header) || RtlCompareMemory(header, "RSDT", 4) != 4)
        return;
    ULONG length = dword(header + 4);
    if (length < 36 || length > 36 + 4 * 32)
        return;
    UCHAR rsdt[36 + 4 * 32];
    if (!physical(rsdt_at, rsdt, length))
        return;
    ULONG used = 0;
    for (ULONG entry = 36; entry + 4 <= length && used + 64 <= MAX_RECORD; entry += 4) {
        ULONG table = dword(rsdt + entry);
        UCHAR head[64];
        if (!physical(table, head, 8))
            continue;
        ULONG size = dword(head + 4);
        if (size > 64)
            size = 64;
        if (size < 8 || !physical(table, record + used, size))
            continue;
        used += size;
    }
    save(L"Tables", record, used);
}

static void probe_cmos(void) {
    UCHAR cmos[128];
    ULONG read = HalGetBusData(Cmos, 0, 0, cmos, sizeof cmos);
    save(L"Cmos", cmos, read);
}

static void probe_pci(void) {
    ULONG used = 0;
    ULONG ohci_used = 0;
    static UCHAR ohci[512];
    for (ULONG bus = 0; bus < 2; bus++) {
        for (ULONG dev = 0; dev < PCI_MAX_DEVICES; dev++) {
            for (ULONG fn = 0; fn < PCI_MAX_FUNCTION; fn++) {
                PCI_SLOT_NUMBER slot;
                slot.u.AsULONG = 0;
                slot.u.bits.DeviceNumber = dev;
                slot.u.bits.FunctionNumber = fn;
                UCHAR config[256];
                if (HalGetBusDataByOffset(PCIConfiguration, bus, slot.u.AsULONG, config, 0, sizeof config)
                        != sizeof config
                    || dword(config) == 0xffffffffu || dword(config) == 0)
                    continue;
                if (used + 8 + sizeof config <= MAX_RECORD) {
                    RtlCopyMemory(record + used, &bus, 4);
                    RtlCopyMemory(record + used + 4, &slot.u.AsULONG, 4);
                    RtlCopyMemory(record + used + 8, config, sizeof config);
                    used += 8 + sizeof config;
                }
                if (bus == 0 && dword(config) == OHCI_ID && ohci_used + 4 + 28 * 4 <= sizeof ohci) {
                    ULONG bar = dword(config + 0x10) & ~0xfffu;
                    PHYSICAL_ADDRESS at;
                    at.QuadPart = bar;
                    PULONG regs = bar ? MmMapIoSpace(at, 0x1000, MmNonCached) : NULL;
                    RtlCopyMemory(ohci + ohci_used, &slot.u.AsULONG, 4);
                    ohci_used += 4;
                    for (ULONG i = 0; i < 28; i++) {
                        ULONG offset = i < 24 ? i * 4 : 0x100 + (i - 24) * 4;
                        ULONG value = regs ? READ_REGISTER_ULONG(regs + offset / 4) : 0xdeadbeefu;
                        RtlCopyMemory(ohci + ohci_used, &value, 4);
                        ohci_used += 4;
                    }
                    if (regs)
                        MmUnmapIoSpace(regs, 0x1000);
                }
                /* Function 0 without the multi-function bit: the device has no more functions. */
                if (fn == 0 && !(config[0x0e] & 0x80))
                    break;
            }
        }
    }
    save(L"Pci", record, used);
    save(L"Ohci", ohci, ohci_used);
}

static void probe_ports(void) {
    UCHAR ports[1 + 2 * 3 + 16];
    ports[0] = inb(0x64);
    USHORT words[3] = {inw(0x8000), inw(0x8002), inw(0x8086)};
    RtlCopyMemory(ports + 1, words, sizeof words);
    for (USHORT i = 0; i < 16; i++)
        ports[7 + i] = inb(0x8018 + i);
    save(L"Ports", ports, sizeof ports);
}

static void probe_bios_data(void) {
    UCHAR bda[256];
    if (!physical(0x400, bda, sizeof bda))
        return;
    save(L"Bda", bda, sizeof bda);
    ULONG ebda = (ULONG)(bda[0x0e] | bda[0x0f] << 8) << 4;
    UCHAR extended[1024];
    if (ebda >= 0x80000 && ebda < 0xa0000 && physical(ebda, extended, sizeof extended))
        save(L"Ebda", extended, sizeof extended);
}

static void NTAPI unload(PDRIVER_OBJECT driver) {
    (void)driver;
}

NTSTATUS NTAPI DriverEntry(PDRIVER_OBJECT driver, PUNICODE_STRING registry) {
    ULONG chars = registry->Length / sizeof(WCHAR);
    if (chars >= sizeof key / sizeof key[0])
        return STATUS_NAME_TOO_LONG;
    RtlCopyMemory(key, registry->Buffer, chars * sizeof(WCHAR));
    key[chars] = 0;
    probe_ports();
    probe_cmos();
    probe_pci();
    probe_acpi();
    probe_bios_data();
    driver->DriverUnload = unload;
    DbgPrint("DrossProbe: recorded\n");
    return STATUS_SUCCESS;
}
