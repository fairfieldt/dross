// SPDX-License-Identifier: GPL-2.0-or-later
//! Only private PMGR/config guards and fixed kernel CREATE/MAP syscalls.
use super::*;
use link::retained_map::{self, MappingHardware};
#[path = "map_io.rs"]
pub(super) mod map_io;

pub(super) fn receive_dma(capsule: &OwnedHandle) -> Result<OwnedHandle, Error> {
    let mut message = owned::receive(
        capsule.as_handle(),
        Deadline::from_now(Duration::from_secs(2)),
    )?;
    if message.handle_count() != 1 {
        return Err(Error::InvalidArgs);
    }
    let meta = dma_descriptor(message.bytes(), message.handle_count())?;
    let resource = take(&mut message, &meta, "dma")?;
    if !retained_map::authority(&info(resource.as_handle().as_raw())?) {
        return Err(Error::AccessDenied);
    }
    Ok(resource)
}
impl<P: PinCtrl> MappingHardware for Native<P> {
    fn mapping_power(&mut self, deadline: u64) -> Result<link::DartPower, Fault> {
        link::cold_progress::note(link::cold_progress::Stage::PmgrReadRequest, 0, 0);
        let result = self.pmgr.read_state(apple_pmgr::Domain::PcieGp, deadline);
        link::cold_progress::note(link::cold_progress::Stage::PmgrReadReturn, 0,
            if result.is_ok() { 1 } else { 2 });
        let value = result.map_err(|_| Fault::Transport)?;
        Ok(link::DartPower {
            raw: value.raw,
            measured_ns: value.measured_ns,
            uncertain: value.uncertain,
        })
    }
    fn mapping_group(
        &mut self,
        deadline: u64,
        clock: &mut link::ClockGuard,
    ) -> Result<(link::BarSnapshot, u32, u32), Fault> {
        let pages = core::array::from_fn(|i| self.pages[i].view.address());
        link::cold_progress::note(link::cold_progress::Stage::MappingGroupEntry, 0, 0);
        // SAFETY: all six fixed4KiB views remain owned and admitted by Native.
        let result = unsafe { map_io::group(&pages, deadline, clock) };
        link::cold_progress::note(link::cold_progress::Stage::MappingGroupReturn, 0,
            if result.is_ok() { 1 } else { 2 });
        result
    }
    fn prepare_owned_memory(&mut self) -> Result<(), Fault> {
        self.dma
            .as_mut()
            .ok_or(Fault::Unsupported)?
            .prepare()
            .map_err(|error| {
                println!("apple-pcie-link: owned DMA Memory {error:?}; held until reset");
                Fault::Transport
            })
    }
    fn create_retained_domain(&mut self) -> Result<(), Fault> {
        self.dma
            .as_mut()
            .ok_or(Fault::Unsupported)?
            .create()
            .map_err(|error| {
                println!(
                    "apple-pcie-link: DMA CREATE {error:?} state={:?}; retained",
                    self.dma.as_ref().map(|d| d.state())
                );
                Fault::Transport
            })
    }
    fn map_owned_memory(&mut self) -> Result<(), Fault> {
        self.dma
            .as_mut()
            .ok_or(Fault::Unsupported)?
            .map()
            .map_err(|error| {
                println!(
                    "apple-pcie-link: DMA MAP {error:?} state={:?}; retained",
                    self.dma.as_ref().map(|d| d.state())
                );
                Fault::Transport
            })
    }
}
