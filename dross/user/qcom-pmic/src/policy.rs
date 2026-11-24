// SPDX-License-Identifier: GPL-2.0-only
//! Request admission before touching the arbiter. The bind-time client identity is never read from a packet.
use dross_rt::{Error, abi::pmic};
use qcom_spmi::{
    Arbiter, Regs,
    controls::{self, Profile, Request},
    inventory,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Client {
    Reset,
    Keys,
    KeyIrq,
    Vibra,
    Battery,
    Inventory,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Operation {
    Version,
    Peripheral(u16, usize),
    Read(u8, u16, usize),
    LastFailure,
    KeyControl(Request),
    /// One byte written to a charger register in the battery's own fixed set.
    BatteryWrite(u16, u8),
    IrqEvent,
    IrqRearm,
    Pulse(u8, u32),
    MotorOff,
    Bootloader,
}

impl Client {
    fn read_allowed(self, address: u64, len: u64) -> bool {
        let rows = &inventory::READ_GRANTS;
        let ranges = match self {
            Self::Keys | Self::KeyIrq => &rows[..2],
            Self::Vibra => &rows[2..3],
            Self::Battery => &rows[5..],
            Self::Inventory => &rows[..5],
            Self::Reset => return false,
        };
        ranges.iter().any(|&(_, slave, first, count)| {
            let base = inventory::flat(slave, first);
            address >= base && address + len <= base + u64::from(count)
        })
    }

    pub fn decode(self, request: pmic::Request, now: u64) -> Result<Operation, Error> {
        use Operation::*;
        let pmic::Request { deadline, op, a, b } = request;
        if now >= deadline {
            return Err(Error::TimedOut);
        }
        Ok(match op {
            pmic::READ if a < 1 << 20 && (1..=8).contains(&b) => {
                if !self.read_allowed(a, b) {
                    return Err(Error::AccessDenied);
                }
                Read((a >> 16) as u8, a as u16, b as usize)
            }
            pmic::READ => return Err(Error::InvalidArgs),
            pmic::VERSION if self == Self::Inventory && a == 0 && b == 0 => Version,
            pmic::LAST_FAILURE_OP if self == Self::Inventory && a == 0 && b == 0 => LastFailure,
            pmic::PERIPHERAL if self == Self::Inventory && a <= 0xfff && b <= 0xff => {
                let ppid = a as u16;
                if !self.read_allowed(inventory::page_of_ppid(ppid), 0x100) {
                    return Err(Error::AccessDenied);
                }
                Peripheral(ppid, b as usize)
            }
            // The battery client may set the charge-current limit, the charge watchdog and its
            // check-in, and nothing else on the charger, and each only to the values the Fajita
            // charge owner uses (driver/fajita-charger). The policy that decides when is powerd's,
            // over this narrow window; no other register or value is writable.
            pmic::WRITE if self == Self::Battery && b <= u8::MAX.into() && (a >> 32) == 1 => {
                let address = a as u16;
                if (a >> 16) & 0xffff != 2 || !battery_value_allowed(address, b as u8) {
                    return Err(Error::AccessDenied);
                }
                BatteryWrite(address, b as u8)
            }
            pmic::WRITE if self == Self::KeyIrq => {
                let len = (a >> 32) as usize;
                if !(1..=8).contains(&len)
                    || a & 0xfff0_0000 != 0
                    || (len < 8 && b >> (8 * len) != 0)
                {
                    return Err(Error::InvalidArgs);
                }
                let (slave, address) = (((a >> 16) & 0xf) as u8, a as u16);
                if !(0..len).all(|i| {
                    address
                        .checked_add(i as u16)
                        .is_some_and(|off| controls::write_allowed(Profile::Irq, slave, off))
                }) {
                    return Err(Error::AccessDenied);
                }
                KeyControl(Request::Write {
                    slave,
                    address,
                    data: b.to_le_bytes(),
                    len,
                })
            }
            pmic::IRQ_ENABLE if self == Self::KeyIrq && a <= 0xfff && b <= 1 => {
                KeyControl(Request::IrqEnable {
                    ppid: key_ppid(a)?,
                    on: b == 1,
                })
            }
            pmic::IRQ_STATUS if self == Self::KeyIrq && a <= 0xfff && b == 0 => {
                KeyControl(Request::IrqStatus { ppid: key_ppid(a)? })
            }
            pmic::IRQ_CLEAR if self == Self::KeyIrq && a <= 0xfff && b <= 0xff => {
                KeyControl(Request::IrqClear {
                    ppid: key_ppid(a)?,
                    bits: b as u8,
                })
            }
            pmic::IRQ_FOREIGN if self == Self::KeyIrq && a == 0 && b == 0 => {
                KeyControl(Request::Foreign)
            }
            pmic::IRQ_EVENT if self == Self::KeyIrq && a == 0 && b == 0 => IrqEvent,
            pmic::IRQ_REARM if self == Self::KeyIrq && a == 0 && b == 0 => IrqRearm,
            pmic::VIBRA_PULSE
                if self == Self::Vibra && a <= u8::MAX.into() && b <= u32::MAX.into() =>
            {
                Pulse(a as u8, b as u32)
            }
            pmic::VIBRA_OFF if self == Self::Vibra && a == 0 && b == 0 => MotorOff,
            pmic::BOOTLOADER if self == Self::Reset && a == 0 && b == 0 => Bootloader,
            _ => return Err(Error::AccessDenied),
        })
    }
}

/// PMI8998 SID 2, R11 smb-reg.h. FAST_CHARGE_CURRENT_CFG (0x1061) in 25 mA steps: at most 78
/// (1950 mA, DTBO 21's ibatmax-normal-ma). USBIN_CURRENT_LIMIT_CFG (0x1370), 25 mA steps: at most
/// 72 (1.8 A, DTBO 21's qcom,usb-icl-ua); the owner sets what the source advertises and AICL stays
/// on. WD_CFG (0x1651): off or the timer on. SNARL_BARK_BITE_WD_CFG (0x1653): the inherited 0x0f or
/// the owner's 0x83 (bite disables charging, 8 s bite). BARK_BITE_WDOG_PET (0x1643): the pet bit
/// only; the register is a command and reads back as nothing, so it is the one write without a
/// readback comparison. Float voltage, JEITA, termination, AICL and the enable command are not
/// writable (fajita_charger::normal).
pub fn battery_value_allowed(address: u16, value: u8) -> bool {
    match address {
        0x1061 => value <= 78,
        0x1370 => value <= 72,
        // USBIN_CMD_IL: only USBIN_SUSPEND (bit 0), the input suspend/resume R11 smblib_set_usb_suspend
        // writes; BAT_2_SYS_FET_DIS (bit 1) never.
        0x1340 => value <= 1,
        // WDOG_RST: its one bit, a command (R11 smb-reg.h:900-901).
        0x1640 => value == 1,
        0x1651 => value <= 1,
        0x1653 => matches!(value, 0x0f | 0x83),
        0x1643 => value == 1,
        _ => false,
    }
}

/// The charger peripherals those registers sit in (CHGR 0x1000, USBIN 0x1300, MISC 0x1600 on SID 2):
/// spmid maps their channel pages writable, beside the key and haptics peripherals.
pub const BATTERY_WRITE_PPIDS: [u16; 3] = [0x210, 0x213, 0x216];

/// Whether the owner compares a battery write with what the register then reads.
pub fn battery_write_reads_back(address: u16) -> bool {
    !matches!(address, 0x1643 | 0x1640)
}

/// spmid's own dead-man for the charge watchdog. Once the battery client has armed the charger's
/// watchdog (WD_CFG = 1), it must keep asking; if it sends nothing for `CHARGE_GUARD_NS` (it died,
/// hung, or its image is ending without a planned stop) spmid zeroes FCC and puts the inherited
/// watchdog back itself, so a bite can't leave the charger disabled into the next boot. Only a reset
/// with no software at all (a hardware watchdog) gets past it; powerd recovers that case at start.
pub const CHARGE_GUARD_NS: u64 = 3_000_000_000;
#[derive(Default)]
pub struct ChargeGuard {
    armed: bool,
    last: u64,
}
impl ChargeGuard {
    /// At spmid's start: whatever an earlier run (or owner) left armed is watched from now.
    pub fn new(armed: bool, now: u64) -> Self {
        Self { armed, last: now }
    }
    /// Every battery request, after it ran: the time, and an arm or disarm write.
    pub fn note(&mut self, op: &Operation, ok: bool, now: u64) {
        self.last = now;
        if let (Operation::BatteryWrite(0x1651, value), true) = (op, ok) {
            self.armed = *value == 1;
        }
    }
    pub fn armed(&self) -> bool {
        self.armed
    }
    /// When spmid must act, if armed.
    pub fn deadline(&self) -> Option<u64> {
        self.armed.then(|| self.last.saturating_add(CHARGE_GUARD_NS))
    }
    pub fn due(&self, now: u64) -> bool {
        self.deadline().is_some_and(|at| now >= at)
    }
    /// spmid zeroed and disarmed (or found it disarmed).
    pub fn disarmed(&mut self) {
        self.armed = false;
    }
}

/// What spmid writes when the guard is due or spmid stops with it armed: FCC zero first, then the
/// inherited watchdog (timer off, then 0x0f), each read back. The same order as the owner's stop.
pub const GUARD_WRITES: [(u16, u8); 3] = [(0x1061, 0), (0x1651, 0), (0x1653, 0x0f)];

fn key_ppid(a: u64) -> Result<u16, Error> {
    let ppid = a as u16;
    controls::irq_ppids(Profile::Irq)
        .contains(&ppid)
        .then_some(ppid)
        .ok_or(Error::AccessDenied)
}

pub fn peripheral<R: Regs>(bus: &Arbiter<R>, ppid: u16, n: usize) -> Result<u64, Error> {
    let apid = bus.nth_apid(ppid, n).ok_or(Error::NotFound)?;
    let entry = bus.entry(apid).ok_or(Error::NotFound)?;
    Ok(inventory::pack_peripheral(
        apid,
        entry,
        bus.apid_for(ppid) == Some(apid),
        bus.count(ppid),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(client: Client, op: u64, a: u64, b: u64) -> Result<Operation, Error> {
        let request = pmic::Request {
            op,
            a,
            b,
            deadline: 2,
        };
        client.decode(pmic::Request::decode(&request.encode()).unwrap(), 1)
    }

    #[test]
    fn production_clients_have_disjoint_read_ranges_and_no_raw_writes() {
        let clients = [Client::Keys, Client::Vibra, Client::Battery];
        let samples = [0x00810, 0x3c046, 0x24150];
        for (i, client) in clients.into_iter().enumerate() {
            for (j, addr) in samples.into_iter().enumerate() {
                assert_eq!(ask(client, pmic::READ, addr, 1).is_ok(), i == j);
                assert_eq!(
                    ask(client, pmic::WRITE, (1 << 32) | addr, 0),
                    Err(Error::AccessDenied)
                );
            }
            assert_eq!(
                ask(client, pmic::WRITE, (1 << 32) | 0x088f, 4),
                Err(Error::AccessDenied)
            );
            assert_eq!(
                ask(client, pmic::IRQ_ENABLE, 0x008, 1),
                Err(Error::AccessDenied)
            );
        }
    }

    #[test]
    fn only_reset_can_request_the_fixed_reason_and_only_vibra_can_pulse() {
        for client in [
            Client::Reset,
            Client::Keys,
            Client::KeyIrq,
            Client::Vibra,
            Client::Battery,
            Client::Inventory,
        ] {
            assert_eq!(
                ask(client, pmic::BOOTLOADER, 0, 0).is_ok(),
                client == Client::Reset
            );
            assert_eq!(
                ask(client, pmic::BOOTLOADER, 2, 0),
                Err(Error::AccessDenied)
            );
            assert_eq!(
                ask(client, pmic::VIBRA_PULSE, 0x28, 100).is_ok(),
                client == Client::Vibra
            );
        }
        assert_eq!(
            ask(Client::Reset, pmic::READ, 0x088f, 1),
            Err(Error::AccessDenied)
        );
    }

    #[test]
    fn qualification_key_writes_cannot_change_reset_haptics_or_battery() {
        for address in [0x088f, 0x3c046, 0x21042, 0x08d0, 0x0842] {
            assert_eq!(
                ask(Client::KeyIrq, pmic::WRITE, (1 << 32) | address, 0),
                Err(Error::AccessDenied)
            );
        }
        assert_eq!(
            ask(Client::KeyIrq, pmic::WRITE, (2 << 32) | 0x0816, 0),
            Err(Error::AccessDenied)
        );
        assert_eq!(
            ask(Client::KeyIrq, pmic::IRQ_CLEAR, 0x3c0, 1),
            Err(Error::AccessDenied)
        );
        assert!(ask(Client::KeyIrq, pmic::WRITE, (1 << 32) | 0x0816, 1).is_ok());
        assert!(ask(Client::KeyIrq, pmic::IRQ_CLEAR, 0x008, 1).is_ok());
    }

    #[test]
    fn battery_writes_are_four_registers_and_their_owner_values_only() {
        let w = |address: u64, value: u64| ask(Client::Battery, pmic::WRITE, (1 << 32) | 0x2_0000 | address, value);
        for (address, value) in [(0x1061, 0), (0x1061, 65), (0x1061, 78), (0x1370, 20), (0x1370, 60), (0x1370, 72), (0x1340, 0), (0x1340, 1), (0x1640, 1), (0x1651, 0), (0x1651, 1), (0x1653, 0x0f), (0x1653, 0x83), (0x1643, 1)] {
            assert_eq!(w(address, value), Ok(Operation::BatteryWrite(address as u16, value as u8)));
        }
        for (address, value) in [(0x1061, 79), (0x1061, 0xff), (0x1370, 73), (0x1340, 2), (0x1340, 3), (0x1640, 0), (0x1651, 2), (0x1653, 0), (0x1653, 0x80), (0x1643, 0), (0x1060, 0), (0x1070, 0), (0x1366, 0), (0x1380, 0)] {
            assert_eq!(w(address, value), Err(Error::AccessDenied), "{address:#x}={value:#x}");
        }
        // Another slave, stray high address bits or a multi-byte write.
        assert_eq!(ask(Client::Battery, pmic::WRITE, (1 << 32) | 0x3_1061, 0), Err(Error::AccessDenied));
        assert_eq!(ask(Client::Battery, pmic::WRITE, (1 << 32) | 0x102_1061, 0), Err(Error::AccessDenied));
        assert_eq!(ask(Client::Battery, pmic::WRITE, (2 << 32) | 0x2_1061, 0), Err(Error::AccessDenied));
        // Only the battery client.
        for client in [Client::Keys, Client::Vibra, Client::Inventory, Client::Reset] {
            assert_eq!(ask(client, pmic::WRITE, (1 << 32) | 0x2_1061, 0), Err(Error::AccessDenied));
        }
        assert!(battery_write_reads_back(0x1061) && !battery_write_reads_back(0x1643) && !battery_write_reads_back(0x1640));
        // Every admitted write lands in a peripheral whose channel spmid maps writable.
        for address in [0x1061u16, 0x1340, 0x1370, 0x1640, 0x1643, 0x1651, 0x1653] {
            assert!(BATTERY_WRITE_PPIDS.contains(&qcom_spmi::ppid(2, address)), "{address:#x}");
        }
    }

    #[test]
    fn the_charge_guard_acts_only_after_an_armed_client_goes_quiet() {
        let s = 1_000_000_000;
        let arm = Operation::BatteryWrite(0x1651, 1);
        let mut g = ChargeGuard::new(false, 0);
        assert!(!g.due(100 * s), "nothing armed, nothing to do");
        g.note(&arm, false, s);
        assert!(!g.armed(), "a refused arm write arms nothing");
        g.note(&arm, true, s);
        assert!(g.armed() && !g.due(3 * s) && g.due(4 * s));
        // Polls keep it from acting.
        for t in 2..20 {
            g.note(&Operation::Read(2, 0x1006, 1), true, t * s);
            assert!(!g.due(t * s + 2 * s));
        }
        g.note(&Operation::BatteryWrite(0x1651, 0), true, 20 * s);
        assert!(!g.armed() && !g.due(100 * s), "the owner's own disarm");
        // An earlier run left it armed: watched from spmid's start.
        let g = ChargeGuard::new(true, 50 * s);
        assert!(!g.due(52 * s) && g.due(53 * s));
        assert!(GUARD_WRITES.iter().all(|&(a, v)| battery_value_allowed(a, v)));
        assert_eq!(GUARD_WRITES[0], (0x1061, 0), "zero current before the watchdog");
    }

    #[test]
    fn inventory_is_read_only_and_has_no_battery_page() {
        assert_eq!(
            ask(Client::Inventory, pmic::PERIPHERAL, 0x3d0, 0),
            Ok(Operation::Peripheral(0x3d0, 0))
        );
        assert_eq!(
            ask(Client::Inventory, pmic::PERIPHERAL, 0x241, 0),
            Err(Error::AccessDenied)
        );
        assert_eq!(
            ask(Client::Inventory, pmic::WRITE, (1 << 32) | 0x3d046, 0),
            Err(Error::AccessDenied)
        );
    }

    #[test]
    fn expired_or_malformed_commands_cannot_reach_the_bus() {
        let late = pmic::Request {
            deadline: 2,
            op: pmic::BOOTLOADER,
            a: 0,
            b: 0,
        };
        assert_eq!(Client::Reset.decode(late, 2), Err(Error::TimedOut));
        assert_eq!(
            pmic::Request::decode(&[0; pmic::REQUEST_BYTES]).err(),
            Some(Error::InvalidArgs)
        );
        assert_eq!(
            pmic::Request::decode(&late.encode()[..31]).err(),
            Some(Error::InvalidArgs)
        );
        assert_eq!(
            ask(Client::KeyIrq, pmic::WRITE, (9 << 32) | 0x0816, 0),
            Err(Error::InvalidArgs)
        );
        assert_eq!(
            ask(Client::Keys, pmic::READ, 0x08ff, 2),
            Err(Error::AccessDenied)
        );
        assert_eq!(
            ask(Client::Battery, pmic::READ, u64::MAX, 8),
            Err(Error::InvalidArgs)
        );
    }
}
