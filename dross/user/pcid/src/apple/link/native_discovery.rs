// SPDX-License-Identifier: GPL-2.0-or-later
//! Fixed native selector and READ-only BAR0 adapter; no core/MMIO store.
use super::*;
use dross_rt::println;
#[cfg(target_arch = "aarch64")]
#[path = "halfword.rs"]
mod halfword;

fn active(pages: &[MmioPage], deadline: u64, clock: &mut link::ClockGuard) -> Result<(), Fault> {
    let access = ConfigAccess {
        pages,
        action: link::ConfigAction::WifiMemory,
        before: None,
        written: Some(2),
        actual: None,
    };
    access.guard(deadline, clock)?;
    for (page, offset, expected) in [
        (2, 0x20, 0xc100c000),
        (2, 0x24, 0x0001fff1),
        (2, 0x28, 0),
        (2, 0x2c, 0),
        (3, 0x10, 0xc1000004),
        (3, 0x14, 0),
        (3, 0x18, 0xc0000004),
        (3, 0x1c, 0),
    ] {
        if access.checked_read(page, offset, deadline, clock)? != expected {
            return Err(Fault::Config);
        }
    }
    Ok(())
}
fn selected(
    pages: &[MmioPage],
    page: u32,
    deadline: u64,
    clock: &mut link::ClockGuard,
) -> Result<(), Fault> {
    active(pages, deadline, clock)?;
    clock.observe(sys::clock(), deadline)?;
    let value = pages[3].read(0x80);
    clock.observe(sys::clock(), deadline)?;
    if value? != page {
        return Err(Fault::Readback);
    }
    Ok(())
}
impl<P: PinCtrl> link::DiscoveryHardware for Native<P> {
    fn select_window(
        &mut self,
        action: link::WindowSelect,
        deadline: u64,
        clock: &mut link::ClockGuard,
    ) -> Result<(), Fault> {
        struct Access<'a> {
            pages: &'a [MmioPage],
            action: link::WindowSelect,
            last: Option<u32>,
            written: bool,
        }
        impl link::WindowIo for Access<'_> {
            fn now(&mut self) -> u64 {
                sys::clock()
            }
            fn read(&mut self, deadline: u64, clock: &mut link::ClockGuard) -> Result<u32, Fault> {
                active(self.pages, deadline, clock)?;
                clock.observe(sys::clock(), deadline)?;
                let raw = self.pages[3].read(0x80);
                clock.observe(sys::clock(), deadline)?;
                let raw = raw?;
                self.last = Some(raw);
                Ok(raw)
            }
            fn prepare_store(
                &mut self,
                deadline: u64,
                clock: &mut link::ClockGuard,
            ) -> Result<(), Fault> {
                selected(self.pages, self.action.before(), deadline, clock)?;
                io::device_fence();
                Ok(())
            }
            fn write(&mut self, value: u32) -> Result<(), Fault> {
                if value != self.action.page() {
                    return Err(Fault::Config);
                }
                self.written = true;
                io::write32(self.pages[3].view.address() + 0x80, value);
                io::device_fence();
                Ok(())
            }
        }
        let mut access = Access {
            pages: &self.pages,
            action,
            last: None,
            written: false,
        };
        let result = link::execute_window(&mut access, action, deadline, clock);
        println!(
            "apple-pcie-link: discovery selector offset=0x80 before={:#x} target={:#x} store_attempt={} actual={:?} result={result:?}; no BAR-MMIO store",
            action.before(),
            action.page(),
            access.written,
            access.last
        );
        result
    }
    fn backplane32(
        &mut self,
        page: u32,
        offset: u16,
        deadline: u64,
        clock: &mut link::ClockGuard,
    ) -> link::Sample<u32> {
        let mut raw = None;
        let outcome = (|| {
            if offset & 3 != 0 || offset > 4092 {
                return Err(Fault::Hardware);
            }
            selected(&self.pages, page, deadline, clock)?;
            clock.observe(sys::clock(), deadline)?;
            raw = Some(self.pages[5].read(offset)?);
            clock.observe(sys::clock(), deadline)?;
            Ok(())
        })();
        link::Sample { raw, outcome }
    }
    fn backplane16(
        &mut self,
        page: u32,
        offset: u16,
        deadline: u64,
        clock: &mut link::ClockGuard,
    ) -> link::Sample<u16> {
        let mut raw = None;
        let outcome = (|| {
            if offset & 1 != 0 || offset > 4094 {
                return Err(Fault::Hardware);
            }
            selected(&self.pages, page, deadline, clock)?;
            clock.observe(sys::clock(), deadline)?;
            io::device_fence();
            #[cfg(target_arch = "aarch64")]
            {
                raw = Some(unsafe { halfword::read(self.pages[5].view.address() + offset as u64) });
            }
            #[cfg(not(target_arch = "aarch64"))]
            {
                return Err(Fault::Unsupported);
            }
            io::device_fence();
            clock.observe(sys::clock(), deadline)?;
            Ok(())
        })();
        link::Sample { raw, outcome }
    }
}
impl<P: PinCtrl> Native<P> {
    pub fn discovery_requested(&self) -> bool {
        self.snapshot.is_some()
    }
    /// Collector opens its narrow private RAM file before any hardware work.
    pub fn snapshot_admission(&self) -> Result<(), Error> {
        if let Some(endpoint) = &self.snapshot {
            let message = owned::receive(
                endpoint.as_handle(),
                Deadline::from_now(Duration::from_secs(5)),
            )?;
            if message.handle_count() != 0 || message.bytes() != link::SNAPSHOT_READY {
                return Err(Error::InvalidArgs);
            }
        }
        Ok(())
    }
    /// Publication/confirmed RAM-file readback is software-only, after bounded
    /// hardware work. A peer failure never causes a hardware retry or teardown.
    pub fn publish_discovery(&self, capture: &link::DiscoveryCapture) -> Result<(), Error> {
        let endpoint = self.snapshot.as_ref().ok_or(Error::AccessDenied)?;
        let frame = capture.encode().map_err(|_| Error::InvalidArgs)?;
        let expected = link::snapshot_saved_ack(&frame).ok_or(Error::InvalidArgs)?;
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
