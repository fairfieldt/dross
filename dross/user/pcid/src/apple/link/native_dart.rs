// SPDX-License-Identifier: GPL-2.0-or-later
//! The only new native load surface is two READ-only DART pages and port RO reads.
use super::*;
#[path = "dart_io.rs"]
pub(super) mod dart_io;
impl<P: PinCtrl> link::DartHardware for Native<P> {
    fn dart_group(
        &mut self,
        deadline: u64,
        clock: &mut link::ClockGuard,
    ) -> Result<(link::BarSnapshot, u32), Fault> {
        let pages = core::array::from_fn(|i| self.pages[i].view.address());
        unsafe { dart_io::group(&pages, deadline, clock) }
    }
    fn dart_power(&mut self, deadline: u64) -> Result<link::DartPower, Fault> {
        dart_io::power(&mut self.pmgr, deadline)
    }
    fn dart_read(
        &mut self,
        register: link::DartRegister,
        deadline: u64,
        clock: &mut link::ClockGuard,
    ) -> link::Sample<u32> {
        let pages = core::array::from_fn(|i| self.pages[i].view.address());
        unsafe { dart_io::sample(&pages, register, deadline, clock) }
    }
}
impl<P: PinCtrl> Native<P> {
    pub fn dart_requested(&self) -> bool {
        self.dart_snapshot.is_some()
    }
    pub fn dart_admission(&self) -> Result<(), Error> {
        if let Some(endpoint) = &self.dart_snapshot {
            let message = owned::receive(
                endpoint.as_handle(),
                Deadline::from_now(Duration::from_secs(5)),
            )?;
            if message.handle_count() != 0 || message.bytes() != link::DART_READY {
                return Err(Error::InvalidArgs);
            }
        }
        Ok(())
    }
    pub fn publish_dart(&self, capture: &link::DartCapture) -> Result<(), Error> {
        let endpoint = self.dart_snapshot.as_ref().ok_or(Error::AccessDenied)?;
        let frame = capture.encode().map_err(|_| Error::InvalidArgs)?;
        let expected = link::dart_saved_ack(&frame).ok_or(Error::InvalidArgs)?;
        sys::channel_write(endpoint.as_handle().as_raw(), &frame, &[])?;
        let reply = owned::receive(
            endpoint.as_handle(),
            Deadline::from_now(Duration::from_secs(5)),
        )?;
        if reply.handle_count() != 0 || reply.bytes() != expected {
            return Err(Error::InvalidArgs);
        }
        Ok(())
    }
}
