// SPDX-License-Identifier: GPL-2.0-only
//! Private AMIC4 backend: just the fixed configuration fields used by bottom_tx
//! and the 20 off checks. No user register address or signal register access.
use super::*;
use crate::board::qcom_codec_deadline::Lease;
use qcom_audio::{
    Error as E, Result as R,
    bottom_tx::{Active, Backend, Device},
};
struct Regs<'a, F> {
    port: &'a Port<F>,
    pgd: u8,
    ifd: u8,
    tid: &'a mut u8,
    page: Option<u8>,
    lease: &'a Lease,
}
impl<F: Fn() -> Result<(), Error>> Regs<'_, F> {
    fn xread(&mut self, la: u8, offset: u16) -> R<u8> {
        self.check_lease()?;
        let tid = self
            .tid
            .checked_add(1)
            .filter(|t| *t < 240)
            .ok_or(E::Busy)?;
        *self.tid = tid;
        let [a, b] = ((offset << 4) | 8).to_le_bytes();
        self.port
            .send(&[6, 0x60, la, tid, a, b])
            .map_err(|_| E::Readback)?;
        let (r, n) = self.port.receive().map_err(|_| E::Timeout)?;
        if n != 5 || r[..4] != [5, 0x64, la, tid] {
            return Err(E::Malformed);
        }
        Ok(r[4])
    }
    fn xwrite(&mut self, la: u8, off: u16, v: u8) -> R<()> {
        self.check_lease()?;
        let [a, b] = ((off << 4) | 8).to_le_bytes();
        self.port
            .send(&[6, 0x68, la, a, b, v])
            .map_err(|_| E::Readback)
    }
    fn resolve(&mut self, d: Device, r: u16, write: bool) -> R<(u8, u16)> {
        match d {
            Device::Interface if matches!(r, 0x50 | 0x100 | 0x101) => Ok((self.ifd, 0x800 + r)),
            Device::Codec
                if [
                    0x622, 0x611, 0x610, 0x727, 0xa31, 0xa32, 0xa34, 0xa39, 0xd1d, 0xd1e, 0xd3a,
                ]
                .contains(&r)
                    || (!write && qcom_audio::enchilada_off::PLAN.iter().any(|&(a, _)| a == r)) =>
            {
                let page = (r >> 8) as u8;
                if self.page != Some(page) {
                    self.xwrite(self.pgd, 0x800, page)?;
                    if self.xread(self.pgd, 0x800)? != page {
                        return Err(E::Readback);
                    }
                    self.page = Some(page)
                }
                Ok((self.pgd, 0x800 + (r & 255)))
            }
            _ => Err(E::Invalid),
        }
    }
}
impl<F: Fn() -> Result<(), Error>> Backend for Regs<'_, F> {
    fn check_lease(&self) -> R<()> {
        self.lease
            .check()
            .and_then(|_| self.port.check())
            .map_err(|_| E::Poisoned)
    }
    fn check_off(&mut self) -> R<()> {
        self.page = None;
        qcom_audio::enchilada_off::check_config(|r| self.read(Device::Codec, r))
            .map_err(|_| E::Active)
    }
    fn read(&mut self, d: Device, r: u16) -> R<u8> {
        let (la, o) = self.resolve(d, r, false)?;
        self.xread(la, o)
    }
    fn write(&mut self, d: Device, r: u16, v: u8) -> R<()> {
        let (la, o) = self.resolve(d, r, true)?;
        self.xwrite(la, o, v)
    }
    fn delay_us(&mut self, us: u32) -> R<()> {
        let until = crate::time::now_ns() + 1000 * u64::from(us);
        while crate::time::now_ns() < until {
            self.check_lease()?;
            core::hint::spin_loop()
        }
        self.check_lease()
    }
    fn force_off(&mut self) {
        self.lease.cutoff()
    }
}
pub(super) fn run<F: Fn() -> Result<(), Error>>(
    port: &Port<F>,
    pgd: u8,
    ifd: u8,
    tid: &mut u8,
    lease: &Lease,
    stream: impl FnOnce() -> Result<(), Error>,
) -> Result<(), Error> {
    let mut regs = Regs {
        port,
        pgd,
        ifd,
        tid,
        page: None,
        lease,
    };
    let active = Active::start(&mut regs).map_err(|e| {
        crate::println!("qcom-capture: AMIC4 setup refused {e:?}");
        Error::AccessDenied
    })?;
    quiet_channel(port, pgd, stream)?;
    active.stop().map_err(|e| {
        crate::println!("qcom-capture: AMIC4 off-check refused {e:?}");
        Error::AccessDenied
    })?;
    crate::println!("qcom-capture: AMIC4/ADC4/DEC0 off verified; graph and AFE closed");
    Ok(())
}
