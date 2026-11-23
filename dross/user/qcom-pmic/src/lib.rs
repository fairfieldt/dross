// SPDX-License-Identifier: GPL-2.0-only
//! A private spmid endpoint as a PMIC client. Each request gets its own reply channel so a timed-out
//! operation cannot deliver an old reply to a later request or a restarted client.
#![no_std]
use dross_rt::{Error, Handle, abi::pmic, sys};
use qcom_spmi::{
    Error as Spmi,
    controls::{Bus, VibraReport},
};

pub mod policy;

#[derive(Clone, Copy)]
pub struct Control(pub Handle);

impl Control {
    pub fn call_until(self, op: u64, a: u64, b: u64, deadline: u64) -> Result<u64, Error> {
        if sys::clock() >= deadline {
            return Err(Error::TimedOut);
        }
        let (rx, tx) = sys::channel_create()?;
        let request = pmic::Request { op, a, b, deadline };
        let sent = sys::channel_write(self.0, &request.encode(), &[tx]);
        if sent.is_err() {
            let _ = sys::close(tx);
        }
        let reply = sent.and_then(|()| {
            let mut bytes = [0; pmic::REPLY_BYTES];
            let (n, _) = sys::channel_read(rx, &mut bytes, &mut [], deadline)?;
            pmic::decode_reply(&bytes[..n])
        });
        let _ = sys::close(rx);
        reply
    }

    pub fn call(self, op: u64, a: u64, b: u64) -> Result<u64, Error> {
        self.call_until(op, a, b, sys::after_ms(500))
    }

    pub fn pulse(self, sample: u8, ms: u32) -> Result<(VibraReport, VibraReport), Error> {
        let value = self.call(pmic::VIBRA_PULSE, sample.into(), ms.into())?;
        Ok((report(value), report(value >> 24)))
    }

    pub fn motor_off(self) -> Result<(), Error> {
        self.call(pmic::VIBRA_OFF, 0, 0).map(|_| ())
    }
}

fn report(value: u64) -> VibraReport {
    VibraReport {
        status: value as u8,
        enable: (value >> 8) as u8,
        play: (value >> 16) as u8,
    }
}

fn spmi(e: Error) -> Spmi {
    match e {
        Error::AccessDenied => Spmi::Forbidden,
        Error::NotFound => Spmi::NoPeripheral,
        Error::InvalidArgs => Spmi::Invalid,
        Error::TimedOut => Spmi::Timeout(0),
        _ => Spmi::Failed(0),
    }
}

impl Bus for Control {
    fn read(&mut self, slave: u8, address: u16, out: &mut [u8]) -> Result<(), Spmi> {
        if !(1..=qcom_spmi::MAX_BYTES).contains(&out.len()) || slave >= 16 {
            return Err(Spmi::Invalid);
        }
        let flat = qcom_spmi::inventory::flat(slave, address);
        let result = self
            .call(pmic::READ, flat, out.len() as u64)
            .map_err(spmi)?;
        out.copy_from_slice(&result.to_le_bytes()[..out.len()]);
        Ok(())
    }

    fn write(&mut self, slave: u8, address: u16, data: &[u8]) -> Result<(), Spmi> {
        if !(1..=qcom_spmi::MAX_BYTES).contains(&data.len()) || slave >= 16 {
            return Err(Spmi::Invalid);
        }
        let mut bytes = [0; 8];
        bytes[..data.len()].copy_from_slice(data);
        let place = qcom_spmi::inventory::flat(slave, address) | (data.len() as u64) << 32;
        self.call(pmic::WRITE, place, u64::from_le_bytes(bytes))
            .map(|_| ())
            .map_err(spmi)
    }

    fn irq_enable(&mut self, ppid: u16, on: bool) -> Result<(), Spmi> {
        self.call(pmic::IRQ_ENABLE, ppid.into(), on.into())
            .map(|_| ())
            .map_err(spmi)
    }

    fn irq_status(&mut self, ppid: u16) -> Result<u8, Spmi> {
        self.call(pmic::IRQ_STATUS, ppid.into(), 0)
            .map(|v| v as u8)
            .map_err(spmi)
    }

    fn irq_clear(&mut self, ppid: u16, bits: u8) -> Result<(), Spmi> {
        self.call(pmic::IRQ_CLEAR, ppid.into(), bits.into())
            .map(|_| ())
            .map_err(spmi)
    }

    fn foreign_pending(&mut self, _own: &[u16]) -> (u32, u16) {
        self.call(pmic::IRQ_FOREIGN, 0, 0)
            .map_or((1, u16::MAX), |v| (v as u32, (v >> 32) as u16))
    }
}
