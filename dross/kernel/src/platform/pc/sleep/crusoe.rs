//! Sony R0248E0 only. TM5500/TM5800 BIOS Programmer's Guide (2002-06-14),
//! §2.2, §2.3.1, Table 15 and §4.5.1. All PCI configuration is read-only.
pub(crate) const PM2: u16 = 0x8030;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Config {
    pub pm: u32,        // 78h: PM_CR2_ADDR, PM_CR, PM_CR2_OPT
    pub addr_mask: u32, // F0h: STR_ADDR, STR_MASK
    pub data_ctl: u32,  // F4h: STR_DATA, STR_CTL, reserved
}

impl Config {
    fn owned(self) -> bool {
        self.pm as u16 == PM2 && self.pm & (1 << 22 | 1 << 30) == 1 << 22
    }

    pub fn permits(self, control: u16, value: u16) -> bool {
        // Require a write-only STR snoop selecting SLP_TYP and SLP_EN at
        // the exact PM1a port used by OUTW. Never borrow a PIIX/ALi base.
        const MASK: u16 = 0x3c00;
        self.owned()
            && self.addr_mask == (u32::from(MASK) << 16 | u32::from(control))
            && self.data_ctl as u16 == value & MASK
            && (self.data_ctl >> 16) as u8 == 2
    }
}

pub(crate) trait Registers {
    // None unless the exact function-zero VNB is still present.
    fn config(&mut self) -> Option<Config>;
    fn read_pm2(&mut self) -> u8;
    fn write_pm2(&mut self, value: u8);
}

#[derive(Debug)]
pub(crate) enum Refusal {
    Config(Option<Config>),
    InitialByte(u8),
    NotLatched,
}

pub(crate) fn check(io: &mut impl Registers, control: u16, value: u16) -> Result<(), Refusal> {
    let cfg = io.config();
    if !cfg.is_some_and(|c| c.permits(control, value)) {
        return Err(Refusal::Config(cfg));
    }
    // Only take ownership of a known running arbiter. Never write a
    // reserved bit or clear another owner's already asserted ARB_DIS.
    match io.read_pm2() {
        0 => Ok(()),
        other => Err(Refusal::InitialByte(other)),
    }
}

#[must_use]
pub(crate) struct Held {
    control: u16,
    value: u16,
}

#[derive(Debug)]
pub(crate) enum ArmError {
    Refused(Refusal),
    Uncertain,
}

pub(crate) fn arm(io: &mut impl Registers, control: u16, value: u16) -> Result<Held, ArmError> {
    check(io, control, value).map_err(ArmError::Refused)?;
    let held = Held { control, value };
    io.write_pm2(1);
    if !held.verified(io) {
        return Err(ArmError::Uncertain);
    }
    match io.read_pm2() {
        1 => Ok(held),
        0 => Err(ArmError::Refused(Refusal::NotLatched)), // original byte proved
        _ => Err(ArmError::Uncertain),
    }
}

impl Held {
    fn verified(&self, io: &mut impl Registers) -> bool {
        io.config()
            .is_some_and(|c| c.permits(self.control, self.value))
    }

    // Same proof on pre-entry abort and FACS wake. Firmware may already
    // have cleared the bit. No I/O through a reset/forwarded mapping.
    pub fn restore(self, io: &mut impl Registers) -> bool {
        if !self.verified(io) {
            return false;
        }
        match io.read_pm2() {
            0 => true,
            1 => {
                io.write_pm2(0);
                self.verified(io) && io.read_pm2() == 0
            }
            _ => false,
        }
    }
}

#[cfg(test)]
#[path = "crusoe_tests.rs"]
mod tests;
