//! FADT ("FACP"): power management blocks, the reset register and the DSDT.

use crate::{u8_at, u16_at, u32_at, u64_at, Error, Gas, Sdt};

#[derive(Clone, Copy, Debug)]
pub struct Fadt {
    pub dsdt: u64,
    pub sci_irq: u16,
    /// The port a system writes `acpi_enable` to, to take power management from the firmware: 0 where the machine
    /// is always in ACPI mode.
    pub smi_command: u32,
    pub acpi_enable: u8,
    pub pm1a_event: u32,
    /// Bytes of PM1 event block: status in the first half, enable in the second.
    pub pm1_event_length: u8,
    pub pm1a_control: u32,
    pub pm1b_control: u32,
    pub pm_timer: u32,
    /// The CMOS registers of the clock's day-of-month and month alarms (0: the clock has none), in the clock's own
    /// format (`rtc`).
    pub day_alarm: u8,
    pub month_alarm: u8,
    /// IA-PC boot architecture flags (bit 3: MSI not supported, bit 4: ASPM controls not supported).
    pub iapc_boot_arch: u16,
    pub flags: u32,
    /// `None` unless the FADT says the reset register is supported (flags bit 10).
    pub reset: Option<(Gas, u8)>,
}

impl Fadt {
    pub const RESET_REG_SUP: u32 = 1 << 10;
    /// The clock's alarm can wake the machine from S4.
    pub const RTC_S4: u32 = 1 << 7;
    pub const IAPC_MSI_NOT_SUPPORTED: u16 = 1 << 3;

    pub fn parse(t: &Sdt<'_>) -> Result<Self, Error> {
        if &t.header.signature != b"FACP" {
            return Err(Error::BadSignature);
        }
        let b = t.bytes;
        let flags = u32_at(b, 112)?;
        let x_dsdt = if b.len() >= 148 { u64_at(b, 140)? } else { 0 };
        let reset = if flags & Self::RESET_REG_SUP != 0 && b.len() >= 129 { Some((Gas::parse(b, 116)?, u8_at(b, 128)?)) } else { None };
        Ok(Fadt {
            dsdt: if x_dsdt != 0 { x_dsdt } else { u32_at(b, 40)? as u64 },
            sci_irq: u16_at(b, 46)?,
            smi_command: u32_at(b, 48)?,
            acpi_enable: u8_at(b, 52)?,
            pm1a_event: u32_at(b, 56)?,
            pm1_event_length: u8_at(b, 88)?,
            pm1a_control: u32_at(b, 64)?,
            pm1b_control: u32_at(b, 68)?,
            pm_timer: u32_at(b, 76)?,
            day_alarm: if b.len() > 107 { u8_at(b, 106)? } else { 0 },
            month_alarm: if b.len() > 107 { u8_at(b, 107)? } else { 0 },
            iapc_boot_arch: if b.len() >= 111 { u16_at(b, 109)? } else { 0 },
            flags,
            reset,
        })
    }
}
