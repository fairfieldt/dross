//! The running modem's link, served here: GLINK over the SMEM FIFOs (`qcom_ipc::fifo_edge`), the QRTR router and
//! the modem's file servers (TFTP with wlanmdsp, RMTFS and RFSA over the shared buffer, the service locator), which
//! the modem needs answered for as long as it runs (`wcn3990::discovery::firmware`), as linux-msm's rmtfs,
//! tqftpserv and pd-mapper answer them. Clients' ports (location here, others through the QRTR endpoint) ride the
//! same router.
//!
//! Each `serve` checks the modem is alive first (its watchdog, SMP2P fatal and restart bits) and then runs the
//! link until it has nothing more to do. The GLINK interrupt only ends the wait between serves; the FIFOs decide.
use crate::boot::{Backend, Bell, EPOCH, GLINK_BIT, printable};
use dross_abi::{secure_firmware as sf, vm};
use dross_rt::{Handle, println, sys};
use qcom_ipc::{
    edge::Edge,
    fifo_edge::{FIFO_BYTES, FifoEdge},
    smem::Item,
    smem_owner::Epoch,
    window::Mapped,
};
use qcom_rmtfs::{image::Images, plan::Geometry, service::Service};
use wcn3990::{
    discovery::{State, firmware::FirmwareDiscovery},
    file_service,
    wlan_asset::{ImmutableSource, Verified},
};

/// wlanmdsp, mapped read-only from the sealed copy the UFS owner sent.
pub struct WlanSource {
    at: *const u8,
    len: u64,
}
impl WlanSource {
    /// `at` maps `len` bytes of the sealed wlanmdsp read-only, for the life of the process.
    pub fn new(at: u64, len: u64) -> Self {
        Self { at: at as *const u8, len }
    }
}
// SAFETY: the kernel sealed this copy (MEM_SEAL_FIRMWARE: no writable alias exists anywhere) and this process
// maps it read-only for its whole life.
unsafe impl ImmutableSource for WlanSource {
    fn len(&self) -> u64 {
        self.len
    }
    fn read(&self, offset: u64, bytes: &mut [u8]) -> wcn3990::Result<()> {
        if offset.checked_add(bytes.len() as u64).is_none_or(|e| e > self.len) {
            return Err(wcn3990::Error::Range);
        }
        // SAFETY: inside the mapping (checked).
        unsafe { core::ptr::copy_nonoverlapping(self.at.add(offset as usize), bytes.as_mut_ptr(), bytes.len()) };
        Ok(())
    }
}
// SAFETY: a read-only mapping kept for the process's life.
unsafe impl Send for WlanSource {}

/// The remote file service's buffer: shared with the modem by the session, mapped uncached.
pub struct Share {
    pub memory: Handle,
    at: *mut u8,
    /// Where the modem sees the interior.
    pub interior: u64,
}
unsafe impl Send for Share {}
impl Share {
    pub fn get(session: Handle) -> Result<Self, &'static str> {
        let memory = Handle(sys::secure_firmware(session, sf::SHARE, 0, 0, 0, 0).map_err(|_| "file buffer refused")? as u32);
        Self::map(session, memory)
    }
    pub fn map(session: Handle, memory: Handle) -> Result<Self, &'static str> {
        let size = sys::mem_size(memory).map_err(|_| "file buffer size")?;
        if size < sf::SHARE_INTERIOR_OFFSET + sf::SHARE_INTERIOR_BYTES {
            return Err("file buffer size");
        }
        let at = sys::vm_map(memory, 0, size, 0, vm::READ | vm::WRITE).map_err(|_| "file buffer not mapped")?;
        let interior = sys::secure_firmware(session, sf::ADDRESS, sf::REGION_SHARE, 0, 0, 0).map_err(|_| "file buffer address")?;
        Ok(Self { memory, at: at as *mut u8, interior })
    }
    fn range(&self, offset: usize, len: usize) -> wcn3990::Result<*mut u8> {
        if offset.checked_add(len).is_none_or(|e| e as u64 > sf::SHARE_INTERIOR_BYTES) || len > 65536 {
            return Err(wcn3990::Error::Range);
        }
        // SAFETY: inside the mapped interior (checked).
        Ok(unsafe { self.at.add(sf::SHARE_INTERIOR_OFFSET as usize + offset) })
    }
}

/// The edge and the shared buffer, as the link protocol takes them.
struct Io<'a> {
    edge: &'a mut FifoEdge<Mapped, Bell>,
    share: &'a Share,
}
impl Edge for Io<'_> {
    fn write(&mut self, frame: &[u8]) -> wcn3990::Result<()> {
        self.edge.write(frame)
    }
    fn read_notification(&mut self) -> wcn3990::Result<()> {
        self.edge.read_notification()
    }
    fn available(&mut self) -> wcn3990::Result<usize> {
        self.edge.available()
    }
    fn peek(&mut self, offset: usize, bytes: usize) -> wcn3990::Result<alloc::vec::Vec<u8>> {
        self.edge.peek(offset, bytes)
    }
    fn consume(&mut self, bytes: usize) -> wcn3990::Result<()> {
        self.edge.consume(bytes)
    }
    fn kick(&mut self) -> wcn3990::Result<()> {
        self.edge.kick()
    }
    fn now(&self) -> u64 {
        sys::clock()
    }
}
impl file_service::Memory for Io<'_> {
    fn begin(&mut self) -> wcn3990::Result<()> {
        Ok(())
    }
    fn read(&mut self, offset: usize, out: &mut [u8]) -> wcn3990::Result<()> {
        let at = self.share.range(offset, out.len())?;
        // SAFETY: inside the mapped interior; the modem may write it concurrently, as with Linux's rmtfs.
        for (n, b) in out.iter_mut().enumerate() {
            *b = unsafe { at.add(n).read_volatile() };
        }
        Ok(())
    }
    fn write(&mut self, offset: usize, bytes: &[u8]) -> wcn3990::Result<()> {
        let at = self.share.range(offset, bytes.len())?;
        for (n, b) in bytes.iter().enumerate() {
            // SAFETY: as in `read`.
            unsafe { at.add(n).write_volatile(*b) };
        }
        Ok(())
    }
    fn end(&mut self) -> wcn3990::Result<()> {
        Ok(())
    }
}

pub type Protocol = FirmwareDiscovery<WlanSource, Service>;

pub struct Link {
    pub edge: FifoEdge<Mapped, Bell>,
    pub protocol: Protocol,
    pub share: Share,
    /// The GLINK interrupt's notification, binding and resource.
    pub interrupt: [Handle; 3],
    pub wlan: Handle,
}
unsafe impl Send for Link {}

fn bind_glink(ipc: Handle) -> Result<[Handle; 3], &'static str> {
    let irq = Handle(sys::qcom_ipc(ipc, sf::ipc::INTERRUPT, 0).map_err(|_| "GLINK interrupt grant")? as u32);
    let notification = sys::notify_create().map_err(|_| "notification")?;
    let binding = sys::irq_bind(irq, 481, notification, 1, 0).map_err(|_| "GLINK interrupt bind")?;
    Ok([notification, binding, irq])
}

fn allocated(ipc: Handle, id: u16, size: usize) -> Result<Item, &'static str> {
    let offset = sys::qcom_ipc(ipc, sf::ipc::ALLOCATE, u64::from(id)).map_err(|_| "SMEM item refused")?;
    Ok(Item { offset: offset as usize, size, cached: false })
}

impl Link {
    /// The link of a modem that has just reached ready. `wlan` is the sealed wlanmdsp and where it is mapped;
    /// `nv` the NV images the remote file service starts from.
    pub fn attach(
        backend: &Backend,
        ipc: Handle,
        wlan: (Handle, u64, usize),
        nv: [alloc::vec::Vec<u8>; 4],
    ) -> Result<Self, &'static str> {
        let desc = allocated(ipc, qcom_ipc::fifo_edge::DESCRIPTOR_ITEM, 32)?;
        let tx = allocated(ipc, qcom_ipc::fifo_edge::TX_ITEM, FIFO_BYTES as usize)?;
        // SAFETY: the modem passed authentication and reported a fresh ready in this session's one run (start-up
        // reached Running), and this is the run's first GLINK attach.
        let epoch = unsafe { Epoch::authenticated_glink(EPOCH) }.map_err(|_| "epoch")?;
        let bell = Bell { ipc, bit: GLINK_BIT };
        let edge = FifoEdge::attach(backend.smem.window.clone(), bell, backend.smem.part, desc, tx, epoch, sys::clock)
            .map_err(|_| "GLINK edge")?;
        let interrupt = bind_glink(ipc)?;
        let share = Share::get(backend.session)?;
        let geometry = Geometry::new(share.interior).map_err(|_| "file buffer geometry")?;
        let service = Service::new(geometry, Images::new(nv).map_err(|_| "NV images")?).map_err(|_| "file service")?;
        let source = WlanSource::new(wlan.1, wlan.2 as u64);
        let asset = Verified::verify(source).map_err(|_| "wlanmdsp is not a pinned file")?;
        let mut protocol = FirmwareDiscovery::new(asset, service).map_err(|_| "link")?;
        protocol.begin().map_err(|_| "link begin")?;
        println!("modemd: GLINK attached; file buffer at {:#x}", share.interior);
        Ok(Self { edge, protocol, share, interrupt, wlan: wlan.0 })
    }

    /// Whether the modem is alive: its watchdog quiet, no fatal or restart on SMP2P. Answers SMP2P as it goes,
    /// and turns the proxy votes into the boot floors once the modem hands over.
    pub fn live(backend: &mut Backend) -> Result<(), &'static str> {
        if backend.watchdog_fired() {
            return Err("modem watchdog");
        }
        let effects = backend.observe().map_err(|_| "SMP2P")?;
        if effects.restart || effects.rising & 1 != 0 || !backend.receiver.qualified_ready() {
            println!(
                "modemd: modem state restart={} rising={:08x} qualified={}",
                effects.restart, effects.rising, effects.qualified
            );
            if effects.rising & 1 != 0 {
                match backend.crash_reason() {
                    Some(text) => println!("modemd: modem fatal: {}", printable(&text)),
                    None => println!("modemd: modem fatal, no reason in the modem's partition"),
                }
            }
            return Err("modem stopped");
        }
        if effects.rising & 4 != 0 {
            backend.handover = true;
        }
        if backend.handover && !backend.proxy_released {
            // Once only, failed or not: the modem runs either way, and a run that took the modem over may not hold
            // the lease the way the session that opened it did. A refusal is printed, never a reason to give up.
            if let Err(e) = sys::secure_firmware(backend.session, sf::POWER, sf::RELEASE_PROXY, 0, 0, 0) {
                println!("modemd: proxy votes not released {e:?}; kept until reset");
            }
            backend.proxy_released = true;
        }
        Ok(())
    }

    /// Run the link until it has nothing to do or `budget_ns` is spent. Returns how many GLINK frames moved.
    pub fn serve(&mut self, budget_ns: u64) -> Result<u32, &'static str> {
        let end = sys::clock().saturating_add(budget_ns);
        self.edge.refresh_rx().map_err(|_| "GLINK RX")?;
        let start = self.protocol.observed();
        loop {
            let before = self.protocol.observed();
            let mut io = Io { edge: &mut self.edge, share: &self.share };
            if let Err(e) = self.protocol.poll(&mut io) {
                let f = self.protocol.firmware_observed();
                println!("modemd: link failed {e:?} stage={} raw={:?}", f.failure_stage, f.raw);
                return Err("link");
            }
            let after = self.protocol.observed();
            let idle = after.rx == before.rx && after.tx == before.tx;
            let waiting = self.edge.available().map_err(|_| "GLINK")?;
            if (idle && waiting == 0) || sys::clock() >= end {
                break;
            }
        }
        let now = self.protocol.observed();
        Ok(now.rx.saturating_sub(start.rx) + now.tx.saturating_sub(start.tx))
    }

    /// Wait at most `ns` for the modem to ring.
    pub fn wait(&self, ns: u64) {
        if sys::notify_wait(self.interrupt[0], sys::clock().saturating_add(ns)).is_ok() {
            let _ = sys::irq_ack(self.interrupt[1]);
        }
    }

    pub fn state(&self) -> State {
        self.protocol.state()
    }
}
