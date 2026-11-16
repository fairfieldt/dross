// SPDX-License-Identifier: GPL-2.0-only
//! A `PmicControl` grant as [`qcom_spmi::controls::Bus`]: the kernel keeps the SPMI arbiter and answers each request
//! inside the grant's profile (`PMIC_CONTROL`), and the process holding the grant runs `qcom_spmi::controls`'
//! sequences (key interrupts, the vibration motor) over it.
#![no_std]
use dross_rt::{Error, Handle, abi::pmic::control as c, sys};
use qcom_spmi::{Error as Spmi, controls::Bus};

pub struct Control(pub Handle);

/// The kernel's refusal as the arbiter error the sequences report.
fn spmi(e: Error) -> Spmi {
    match e {
        Error::AccessDenied => Spmi::Forbidden,
        Error::NotFound => Spmi::NoPeripheral,
        Error::InvalidArgs => Spmi::Invalid,
        Error::TimedOut => Spmi::Timeout(0),
        _ => Spmi::Failed(0),
    }
}

fn place(slave: u8, address: u16, len: usize) -> u64 {
    (slave as u64) << 16 | address as u64 | (len as u64) << 32
}

impl Bus for Control {
    fn read(&mut self, slave: u8, address: u16, out: &mut [u8]) -> Result<(), Spmi> {
        let v = sys::pmic_control(self.0, c::READ, place(slave, address, out.len()), 0).map_err(spmi)?;
        out.copy_from_slice(&v.to_le_bytes()[..out.len()]);
        Ok(())
    }
    fn write(&mut self, slave: u8, address: u16, data: &[u8]) -> Result<(), Spmi> {
        let mut bytes = [0u8; 8];
        bytes.get_mut(..data.len()).ok_or(Spmi::Invalid)?.copy_from_slice(data);
        sys::pmic_control(self.0, c::WRITE, place(slave, address, data.len()), u64::from_le_bytes(bytes)).map_err(spmi)?;
        Ok(())
    }
    fn irq_enable(&mut self, ppid: u16, on: bool) -> Result<(), Spmi> {
        sys::pmic_control(self.0, c::IRQ_ENABLE, ppid as u64, on as u64).map_err(spmi)?;
        Ok(())
    }
    fn irq_status(&mut self, ppid: u16) -> Result<u8, Spmi> {
        sys::pmic_control(self.0, c::IRQ_STATUS, ppid as u64, 0).map(|v| v as u8).map_err(spmi)
    }
    fn irq_clear(&mut self, ppid: u16, bits: u8) -> Result<(), Spmi> {
        sys::pmic_control(self.0, c::IRQ_CLEAR, ppid as u64, bits as u64).map_err(spmi)?;
        Ok(())
    }
    /// The kernel counts against the grant's own peripherals, which are the armed ones' superset: an own channel that
    /// isn't armed has its accumulation off and can't have raised the line.
    fn foreign_pending(&mut self, _own: &[u16]) -> (u32, u16) {
        match sys::pmic_control(self.0, c::IRQ_FOREIGN, 0, 0) {
            Ok(v) => (v as u32, (v >> 32) as u16),
            // Unknown: counted as a stray, so the caller leaves the line masked.
            Err(_) => (1, u16::MAX),
        }
    }
}
