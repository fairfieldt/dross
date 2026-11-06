//! The driver on dross: register mappings, the clock, the OETH channel and the serving loop. Two things don't exist yet, non-coherent
//! DMA memory behind an SMMU stream and `socd`, so `NoDma` and `NoSoc` stand where they will go, and `run` stops before it maps
//! anything. On this phone a stray read can reset it, so nothing should touch the block until those are real.
use crate::descriptors::{DEVICE_MAC, Identity, Macs};
use crate::gadget::Driver;
use crate::oeth::{Channel, ChannelError, Front};
use crate::qcom::{self, Clock, Rail, Reset, Soc};
use crate::{Bus, Error, layout};
use dma_memory::DmaMemory;
use dross_rt::abi::vm;
use dross_rt::bootstrap::Bootstrap;
use dross_rt::{Handle, io, println, sys};

const CHANNEL_BIT: u64 = 1;
/// How often the event buffer is looked at, until there's an interrupt to wait on.
const POLL_MS: u64 = 1;
/// Restarts in a row before the supervisor should try instead.
const RESTARTS: u32 = 3;

struct Region {
    base: u64,
    length: u64,
}

impl Region {
    /// Maps the pages holding a block, which needn't start on one: the wrapper's registers don't.
    fn map(boot: &Bootstrap, resource: &str, physical: u64, length: u64) -> Result<Region, Error> {
        let granted = boot.handle(resource).ok_or(Error::Power("register grant"))?;
        let page = physical & !0xfff;
        let bytes = (physical + length).next_multiple_of(4096) - page;
        let memory = sys::mem_physical(granted, page, bytes).map_err(|_| Error::Power("register grant"))?;
        let mapped = sys::vm_map(memory, 0, bytes, 0, vm::READ | vm::WRITE).map_err(|_| Error::Power("register mapping"))?;
        Ok(Region { base: mapped + (physical - page), length })
    }
}

impl Bus for Region {
    fn read(&mut self, offset: u32) -> u32 {
        assert!((offset as u64) + 4 <= self.length && offset % 4 == 0);
        io::device_fence();
        // SAFETY: inside this mapping of the block's registers, aligned.
        let value = unsafe { ((self.base + offset as u64) as *const u32).read_volatile() };
        io::device_fence();
        value
    }
    fn write(&mut self, offset: u32, value: u32) {
        assert!((offset as u64) + 4 <= self.length && offset % 4 == 0);
        io::device_fence();
        // SAFETY: as in `read`.
        unsafe { ((self.base + offset as u64) as *mut u32).write_volatile(value) };
        io::device_fence();
    }
    fn now_us(&mut self) -> u64 {
        sys::clock() / 1000
    }
    fn delay_us(&mut self, us: u32) {
        let end = sys::clock().saturating_add(us as u64 * 1000);
        while sys::clock() < end {
            core::hint::spin_loop();
        }
    }
}

/// Where the Normal-NC mapping and its SMMU stream (`qcom::SMMU_STREAM`) will come from. It can't be made yet.
struct NoDma;

impl NoDma {
    fn allocate(_boot: &Bootstrap, _bytes: usize) -> Result<NoDma, Error> {
        Err(Error::Power("no non-coherent DMA memory yet"))
    }
}

impl DmaMemory for NoDma {
    fn device_address(&self) -> u64 {
        unreachable!()
    }
    fn len(&self) -> usize {
        unreachable!()
    }
    fn read(&self, _offset: usize, _bytes: &mut [u8]) {
        unreachable!()
    }
    fn write(&self, _offset: usize, _bytes: &[u8]) {
        unreachable!()
    }
    fn flush(&self, _offset: usize, _length: usize) {
        unreachable!()
    }
    fn invalidate(&self, _offset: usize, _length: usize) {
        unreachable!()
    }
}

/// Where `socd` will answer. Its requests all fail, so a first run stops at the first one that's needed.
struct NoSoc;

impl Soc for NoSoc {
    fn rail_on(&mut self, _rail: Rail) -> Result<(), Error> {
        Err(Error::Power("no socd for rails yet"))
    }
    fn vote_interconnect(&mut self) -> Result<(), Error> {
        Err(Error::Power("no socd for interconnect votes yet"))
    }
    fn set_clock_rates(&mut self) -> Result<(), Error> {
        Err(Error::Power("no socd for clocks yet"))
    }
    fn gdsc_on(&mut self) -> Result<(), Error> {
        Err(Error::Power("no socd for power domains yet"))
    }
    fn reset(&mut self, _which: Reset, _asserted: bool) -> Result<(), Error> {
        Err(Error::Power("no socd for resets yet"))
    }
    fn clock_on(&mut self, _clock: Clock) -> Result<(), Error> {
        Err(Error::Power("no socd for clocks yet"))
    }
    fn hstx_trim(&mut self) -> Option<u8> {
        None
    }
    fn delay_us(&mut self, us: u32) {
        let end = sys::clock().saturating_add(us as u64 * 1000);
        while sys::clock() < end {
            core::hint::spin_loop();
        }
    }
}

struct Endpoint(Handle);

impl Channel for Endpoint {
    fn send(&mut self, packet: &[u8]) -> Result<(), ChannelError> {
        match sys::channel_write(self.0, packet, &[]) {
            Ok(()) => Ok(()),
            Err(dross_rt::Error::ShouldWait) => Err(ChannelError::Full),
            Err(_) => Err(ChannelError::Closed),
        }
    }
    fn receive(&mut self, packet: &mut [u8]) -> Result<Option<usize>, ChannelError> {
        match sys::channel_read(self.0, packet, &mut [], 0) {
            Ok((length, _)) => Ok(Some(length)),
            Err(dross_rt::Error::TimedOut | dross_rt::Error::ShouldWait) => Ok(None),
            Err(_) => Err(ChannelError::Closed),
        }
    }
}

pub fn run(boot: &Bootstrap) -> Result<(), Error> {
    let channel = boot.handle("ethernet").ok_or(Error::ChannelClosed)?;
    let dma = NoDma::allocate(boot, layout::BYTES)?;
    serve(boot, dma, NoSoc, Endpoint(channel), channel)
}

fn serve<D: DmaMemory, S: Soc, C: Channel>(
    boot: &Bootstrap,
    dma: D,
    mut soc: S,
    mut channel: C,
    handle: Handle,
) -> Result<(), Error> {
    let macs = Macs::from_device(DEVICE_MAC).unwrap();
    let mut qscratch = Region::map(boot, "resource/usb-qscratch", qcom::QSCRATCH_BASE, qcom::QSCRATCH_BYTES)?;
    let mut phy = Region::map(boot, "resource/usb-phy", qcom::QUSB2_BASE, qcom::QUSB2_BYTES)?;
    let core = Region::map(boot, "resource/usb", qcom::CORE_BASE, qcom::CORE_BYTES)?;
    qcom::power_up(&mut soc, &mut qscratch)?;
    let mut driver = Driver::attach(core, dma, Identity::new(macs))?;
    qcom::phy_up(&mut soc, &mut phy)?;
    driver.start()?;
    let mut front = Front::start(&mut channel, macs.device)?;
    let wake = sys::notify_create().map_err(|_| Error::Power("notification"))?;
    sys::channel_bind(handle, wake, CHANNEL_BIT).map_err(|_| Error::ChannelClosed)?;
    println!("dwc3d: running as {:02x?}, host {:02x?}", macs.device, macs.host);
    let mut restarts = 0;
    let result = loop {
        let moved = driver.poll().and_then(|events| Ok(front.poll(&mut driver, &mut channel)? | events));
        match moved {
            Ok(true) => restarts = 0,
            Ok(false) => {
                let _ = sys::notify_wait(wake, sys::after_ms(POLL_MS));
            }
            Err(error) if error.is_recoverable() && restarts < RESTARTS => {
                println!("dwc3d: restarting after {error:?}");
                restarts += 1;
                if let Err(error) = driver.restart() {
                    break Err(error);
                }
            }
            Err(error) => break Err(error),
        }
    };
    let counters = driver.counters();
    println!(
        "dwc3d: stopped after rx {} tx {}, {} and {} errors",
        counters.received, counters.sent, counters.receive_errors, counters.send_errors
    );
    if !driver.stop() {
        println!("dwc3d: the controller wouldn't halt, so its DMA memory stays mapped");
    }
    match result {
        Err(Error::ChannelClosed) => Ok(()),
        other => other,
    }
}
