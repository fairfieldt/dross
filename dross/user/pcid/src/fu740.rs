//! One owner of the FU740's DesignWare PCIe host: its configuration aperture and its inbound MSI receiver. A config
//! transaction temporarily retargets one iATU aperture, so every user in a process locks the same Host rather than
//! making claims of its own. pcid holds it as five's PCI root; rv-gpu's standalone acceptance images claim it too.
use crate::designware::{self, Host};
use alloc::{format, sync::{Arc, Weak}, vec::Vec};
use dross_rt::{Handle, bootstrap::Bootstrap, println, sync::{Mutex, MutexGuard}, sys};
use crate::msi_receiver as receiver;
use receiver::{Cleanup, Resources};

/// A mapped device register range.
pub struct Mapping {
    pub memory: Handle,
    pub base: u64,
    pub len: u64,
}
impl Mapping {
    pub fn new(resource: Handle, phys: u64, len: u64, write: bool) -> Self {
        let memory = sys::mem_physical(resource, phys, len).expect("device memory capability");
        let flags = dross_abi::vm::READ | if write { dross_abi::vm::WRITE } else { 0 };
        let base = sys::vm_map(memory, 0, len, 0, flags).expect("device mapping");
        Self { memory, base, len }
    }
    pub fn read(&self, offset: u32) -> u32 {
        assert!(offset % 4 == 0 && (offset as u64) < self.len);
        designware::fence();
        let result = unsafe { ((self.base + offset as u64) as *const u32).read_volatile() };
        designware::fence();
        result
    }
    pub fn write(&self, offset: u32, value: u32) {
        assert!(offset % 4 == 0 && (offset as u64) < self.len);
        designware::fence();
        unsafe { ((self.base + offset as u64) as *mut u32).write_volatile(value) };
        designware::fence();
    }
}
impl Drop for Mapping {
    fn drop(&mut self) {
        sys::vm_unmap(self.base, self.len).expect("unmap device");
        sys::close(self.memory).expect("close device memory");
    }
}
/// A `NAME 0xBASE 0xSIZE` bootstrap value.
pub fn pair(boot: &Bootstrap, key: &str) -> (u64, u64) {
    crate::function::descriptor(boot, key).expect("resource descriptor")
}
/// The host's DBI and configuration aperture, mapped, and the claimed Host over them.
pub fn claim_host(boot: &Bootstrap) -> (Host, Mapping, Mapping) {
    let (dbi_phys, dbi_len) = pair(boot, "dbi");
    let (config_phys, config_len) = pair(boot, "config");
    let dbi = Mapping::new(boot.handle("resource/dbi").expect("DBI grant"), dbi_phys, dbi_len, true);
    let config = Mapping::new(boot.handle("resource/config").expect("config grant"), config_phys, config_len, true);
    let host = unsafe { Host::claim(dbi.base, config.base, config_phys) }
        .expect("firmware PCIe link/iATU; run pci enum in U-Boot before booti");
    (host, dbi, config)
}
struct Owner {
    host: Mutex<Host>,
    dbi: Mapping,
    _config: Mapping,
    msi: Mutex<MsiState>,
}
const MSI_VECTORS: usize = 32;
const ADDRESS_LOW: u32 = 0x820;
const ADDRESS_HIGH: u32 = 0x824;
const ENABLE: u32 = 0x828;
const MASK: u32 = 0x82c;
const STATUS: u32 = 0x830;
// The demultiplexer's own notification: bit 0 is the PLIC source.
const STOP: u64 = 2;
struct MsiState {
    receiver: Option<Receiver>,
    retained: Option<Resources<Handle>>,
    // Intentionally retain the owner too: the weak registry must not permit a
    // fresh claim over quarantined registers/IRQ after other clients drop.
    quarantine: Option<Arc<Owner>>,
}
impl MsiState {
    const fn new() -> Self { Self { receiver: None, retained: None, quarantine: None } }
}
struct ReceiverStart<'a> {
    owner: &'a Arc<Owner>,
    clients: &'a Arc<Mutex<[Option<(Handle, u64)>; MSI_VECTORS]>>,
    resource: Handle,
    source: u32,
}
impl receiver::Start<Handle> for ReceiverStart<'_> {
    type Error = dross_rt::Error;
    type Worker = dross_rt::thread::JoinHandle;
    fn notification(&mut self) -> sys::Result<Handle> { sys::notify_create() }
    fn irq(&mut self, notification: Handle) -> sys::Result<Handle> {
        sys::irq_bind(self.resource, self.source, notification, 1, 0)
    }
    fn worker(&mut self, notification: Handle, irq: Handle) -> sys::Result<Self::Worker> {
        let owner = self.owner.clone();
        let clients = self.clients.clone();
        dross_rt::thread::spawn_joinable(dross_rt::thread::ANY_CPU,
            move || demultiplex(owner, clients, notification, irq))
    }
}
struct ReceiverCleanup<'a> {
    dbi: &'a Mapping,
    saved: [u32; 4],
    authority: Handle,
}
impl Cleanup<Handle> for ReceiverCleanup<'_> {
    fn quiesce(&mut self) -> bool {
        self.dbi.write(MASK, u32::MAX);
        self.dbi.write(ENABLE, 0);
        self.dbi.write(STATUS, u32::MAX);
        self.dbi.read(ENABLE) == 0 && self.dbi.read(MASK) == u32::MAX
    }
    fn restore(&mut self) -> bool {
        let offsets = [ADDRESS_LOW, ADDRESS_HIGH, ENABLE, MASK];
        for (offset, value) in offsets.into_iter().zip(self.saved) { self.dbi.write(offset, value); }
        offsets.into_iter().zip(self.saved).all(|(offset, value)| self.dbi.read(offset) == value)
    }
    fn close(&mut self, handle: Handle) -> bool { sys::close(handle).is_ok() }
    fn reclaim(&mut self, handle: Handle) -> bool { sys::dma_buffer_reclaim(self.authority, handle).is_ok() }
}
/// The DesignWare receiver is one PLIC source with 32 inbound vectors. One
/// thread clears each vector's status, completes the PLIC claim and signals
/// the vector's client, whose device-side state stays its own to drain.
struct Receiver {
    clients: Arc<Mutex<[Option<(Handle, u64)>; MSI_VECTORS]>>,
    notification: Handle,
    worker: dross_rt::thread::JoinHandle,
    irq: Handle,
    authority: Handle,
    target: Handle,
    physical: u64,
    saved: [u32; 4],
}
/// One inbound MSI route. Program `address` and `data` into the function's
/// MSI capability, and clear its enable before calling `release`.
pub struct MsiVector {
    broker: PciBroker,
    index: u32,
    pub address: u64,
    pub data: u16,
}
impl MsiVector {
    /// Requires the function's MSI off and its bus mastering off.
    pub fn release(self) {
        self.broker.release_vector(self.index);
    }
}
static OWNER: Mutex<Option<Weak<Owner>>> = Mutex::new(None);
/// Assign what firmware left unassigned, before any driver reads a BAR.
pub fn assign_windows(boot: &Bootstrap, host: &mut Host) {
    let windows: Vec<(u64, u64)> = (0..boot.value_u64("windows").unwrap())
        .map(|i| (boot.value_u64(&format!("bus-window/{i}")).unwrap(), pair(boot, &format!("window/{i}")).1))
        .collect();
    match crate::assign::assign_missing(host, &windows) {
        Ok(true) => println!("pci: firmware PCI assignment incomplete; assigned natively"),
        Ok(false) => println!("pci: firmware PCI assignment complete"),
        Err(error) => panic!("PCI memory assignment: {error:?}"),
    }
}
#[derive(Clone)]
pub struct PciBroker(Arc<Owner>);
impl PciBroker {
    pub fn from_claimed(host: Host, dbi: Mapping, config: Mapping) -> Self {
        let mut registry = OWNER.lock();
        assert!(
            registry.as_ref().and_then(Weak::upgrade).is_none(),
            "one PCI config owner"
        );
        let owner = Arc::new(Owner {
            host: Mutex::new(host),
            dbi,
            _config: config,
            msi: Mutex::new(MsiState::new()),
        });
        *registry = Some(Arc::downgrade(&owner));
        Self(owner)
    }
    /// Reuse an existing process owner, or establish the standalone USB owner.
    pub fn claim(boot: &Bootstrap) -> Self {
        let mut registry = OWNER.lock();
        if let Some(owner) = registry.as_ref().and_then(Weak::upgrade) {
            return Self(owner);
        }
        let (mut host, dbi, config) = claim_host(boot);
        assign_windows(boot, &mut host);
        let owner = Arc::new(Owner {
            host: Mutex::new(host),
            dbi,
            _config: config,
            msi: Mutex::new(MsiState::new()),
        });
        *registry = Some(Arc::downgrade(&owner));
        Self(owner)
    }
    pub fn lock(&self) -> MutexGuard<'_, Host> {
        self.0.host.lock()
    }
    /// A quarantined receiver cannot be claimed or reported as released,
    /// including retries after the caller has already consumed its vector.
    pub fn msi_health(&self) -> sys::Result<()> {
        if self.0.msi.lock().quarantine.is_some() {
            Err(dross_rt::Error::NoResources)
        } else {
            Ok(())
        }
    }
    /// Route the next free vector to `notification` with `bits`. The first
    /// vector claims the receiver and PLIC source; the last release restores
    /// them. The caller keeps `notification` open until it releases the vector.
    pub fn msi_vector(&self, boot: &Bootstrap, notification: Handle, bits: u64) -> sys::Result<MsiVector> {
        if bits == 0 { return Err(dross_rt::Error::InvalidArgs); }
        // Kernel type and SIGNAL-rights check, without setting an event bit.
        sys::notify_signal(notification, 0)?;
        let mut msi = self.0.msi.lock();
        if msi.quarantine.is_some() { return Err(dross_rt::Error::NoResources); }
        if msi.receiver.is_none() {
            msi.receiver = Some(self.claim_receiver(boot, &mut msi)?);
        }
        let receiver = msi.receiver.as_ref().unwrap();
        let mut clients = receiver.clients.lock();
        let index = clients.iter().position(Option::is_none).ok_or(dross_rt::Error::NoMemory)?;
        clients[index] = Some((notification, bits));
        let bit = 1u32 << index;
        self.0.dbi.write(STATUS, bit);
        self.0.dbi.write(ENABLE, self.0.dbi.read(ENABLE) | bit);
        self.0.dbi.write(MASK, self.0.dbi.read(MASK) & !bit);
        Ok(MsiVector { broker: self.clone(), index: index as u32, address: receiver.physical, data: index as u16 })
    }
    fn claim_receiver(&self, boot: &Bootstrap, state: &mut MsiState) -> sys::Result<Receiver> {
        let dbi = &self.0.dbi;
        let saved = [dbi.read(ADDRESS_LOW), dbi.read(ADDRESS_HIGH), dbi.read(ENABLE), dbi.read(MASK)];
        if saved[2] != 0 { return Err(dross_rt::Error::Busy); }
        let authority = boot.handle("resource/dma-physical").ok_or(dross_rt::Error::NotFound)?;
        let source = boot.value_u64("pcie-msi").ok_or(dross_rt::Error::NotFound)? as u32;
        let resource = boot.handle("resource/pcie-msi").ok_or(dross_rt::Error::NotFound)?;
        let (target, physical) = sys::dma_buffer_create(authority, 4096)?;
        let mut resources = Resources { target: Some(target), notification: None, irq: None, programmed: true, pinned: true };
        dbi.write(ENABLE, 0);
        dbi.write(MASK, u32::MAX);
        dbi.write(STATUS, u32::MAX);
        dbi.write(ADDRESS_LOW, physical as u32);
        dbi.write(ADDRESS_HIGH, (physical >> 32) as u32);
        let clients = Arc::new(Mutex::new([None; MSI_VECTORS]));
        let started = receiver::start(&mut resources, &mut ReceiverStart {
            owner: &self.0, clients: &clients, resource, source,
        });
        match started {
            Ok((notification, irq, worker)) => Ok(Receiver { clients, notification, worker, irq, authority, target, physical, saved }),
            Err(error) => {
                if !resources.cleanup(&mut ReceiverCleanup { dbi, saved, authority }) {
                    state.quarantine = Some(self.0.clone());
                    state.retained = Some(resources);
                    println!("PCI MSI receiver rollback failed; resources retained");
                }
                Err(error)
            }
        }
    }

    fn release_vector(&self, index: u32) {
        let mut msi = self.0.msi.lock();
        let receiver = msi.receiver.as_mut().expect("MSI receiver");
        let bit = 1u32 << index;
        let dbi = &self.0.dbi;
        let idle = {
            // Serialize hardware status and route ownership with dispatch.
            let mut clients = receiver.clients.lock();
            dbi.write(MASK, dbi.read(MASK) | bit);
            dbi.write(ENABLE, dbi.read(ENABLE) & !bit);
            dbi.write(STATUS, bit);
            clients[index as usize] = None;
            clients.iter().all(Option::is_none)
        };
        if !idle { return; }
        if sys::notify_signal(receiver.notification, STOP).is_err()
            || receiver.worker.wait_until(sys::after_ms(30_000)).is_err() {
            // Keep the receiver and worker handle alive if it did not stop.
            msi.quarantine = Some(self.0.clone());
            println!("PCI MSI receiver did not stop; resources retained");
            return;
        }
        let receiver = msi.receiver.take().unwrap();
        let mut resources = Resources { target: Some(receiver.target), notification: Some(receiver.notification),
            irq: Some(receiver.irq), programmed: true, pinned: true };
        if !resources.cleanup(&mut ReceiverCleanup { dbi, saved: receiver.saved, authority: receiver.authority }) {
            msi.quarantine = Some(self.0.clone());
            msi.retained = Some(resources);
            println!("PCI MSI receiver cleanup failed; resources retained");
        }
    }
}
fn demultiplex(
    owner: Arc<Owner>,
    clients: Arc<Mutex<[Option<(Handle, u64)>; MSI_VECTORS]>>,
    notification: Handle,
    irq: Handle,
) {
    loop {
        let bits = sys::notify_wait(notification, dross_rt::FOREVER).expect("MSI notification");
        if bits & 1 != 0 {
            let clients = clients.lock();
            // Hold the route table before sampling status, through dispatch.
            // Clear before signaling so subsequent device events remain set.
            receiver::dispatch(&clients, || owner.dbi.read(STATUS),
                |status| owner.dbi.write(STATUS, status),
                |target, bits| sys::notify_signal(target, bits).expect("MSI client notification"));
            drop(clients);
            sys::irq_ack(irq).expect("MSI PLIC completion");
        }
        if bits & STOP != 0 {
            return;
        }
    }
}

/// A function broker's configuration and one shared inbound MSI route.
/// The borrowed bootstrap handles remain owned by the supervisor until halt.
pub struct MsiConfig {
    broker: PciBroker,
    boot: Bootstrap,
    vector: Option<MsiVector>,
}
impl MsiConfig {
    pub fn new(broker: PciBroker, boot: &Bootstrap) -> Self {
        Self { broker, boot: Bootstrap { handles: boot.handles.clone(), values: boot.values.clone() }, vector: None }
    }
    pub fn claim(boot: &Bootstrap) -> Self { Self::new(PciBroker::claim(boot), boot) }
}
impl crate::function::ConfigSpace for MsiConfig {
    fn read32(&mut self, bdf: u16, at: u16) -> u32 { self.broker.lock().read32(bdf, at).unwrap_or(u32::MAX) }
    fn write32(&mut self, bdf: u16, at: u16, value: u32) { let _ = self.broker.lock().write32(bdf, at, value); }
    fn write16(&mut self, bdf: u16, at: u16, value: u16) { let _ = self.broker.lock().write16(bdf, at, value); }
    fn write8(&mut self, bdf: u16, at: u16, value: u8) { let _ = self.broker.lock().write8(bdf, at, value); }
    fn allocate_msi(&mut self, notification: Handle, bits: u64) -> sys::Result<(u64, u16)> {
        if self.vector.is_some() { return Err(dross_rt::Error::Busy); }
        let vector = self.broker.msi_vector(&self.boot, notification, bits)?;
        let route = (vector.address, vector.data);
        self.vector = Some(vector);
        Ok(route)
    }
    fn release_msi(&mut self) -> sys::Result<()> {
        if let Some(vector) = self.vector.take() { vector.release(); }
        self.broker.msi_health()
    }
}

/// Configuration as pcid's board variant reaches it: the FU740's DesignWare host (with its MSI receiver), QEMU virt's
/// ECAM, which has no MSI receiver and whose BARs nothing has placed, or a PC's configuration ports, whose BIOS has
/// placed everything and whose interrupts are wired lines.
pub enum Bus {
    Fu740(MsiConfig),
    Ecam(crate::function::Ecam),
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    Pc(crate::pc::Host),
}
impl Bus {
    /// The bootstrap's host: `platform fu740-pcie`, `pci-ecam` or `pc`, as the kernel describes it.
    pub fn claim(boot: &Bootstrap) -> Result<Self, &'static str> {
        match boot.value("platform") {
            Some("pci-ecam") => Ok(Self::Ecam(crate::function::claim_ecam(boot).ok_or("no ECAM")?)),
            Some("fu740-pcie") => Ok(Self::Fu740(MsiConfig::claim(boot))),
            #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
            Some("pc") => Ok(Self::Pc(crate::pc::Host::claim(boot)?)),
            _ => Err("no PCIe host"),
        }
    }
    /// Another view of the same host, with its own MSI route.
    pub fn another(&self) -> Self {
        match self {
            Self::Fu740(config) => Self::Fu740(MsiConfig { broker: config.broker.clone(), boot: Bootstrap {
                handles: config.boot.handles.clone(), values: config.boot.values.clone() }, vector: None }),
            Self::Ecam(ecam) => Self::Ecam(*ecam),
            #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
            Self::Pc(host) => Self::Pc(*host),
        }
    }
}
/// Each host's own answer to one `ConfigSpace` method.
macro_rules! each_host {
    ($self:ident, $host:ident => $call:expr) => {
        match $self {
            Self::Fu740($host) => $call,
            Self::Ecam($host) => $call,
            #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
            Self::Pc($host) => $call,
        }
    };
}
impl crate::function::ConfigSpace for Bus {
    fn ricoh_socket(&mut self, base: u32) -> Option<crate::pc_sleep::cardbus::Socket> {
        each_host!(self, c => c.ricoh_socket(base))
    }
    fn read32(&mut self, bdf: u16, at: u16) -> u32 {
        // The FU740's aperture reads whole registers.
        let at = if matches!(self, Self::Fu740(_)) { at & !3 } else { at };
        each_host!(self, c => c.read32(bdf, at))
    }
    fn write32(&mut self, bdf: u16, at: u16, value: u32) {
        each_host!(self, c => c.write32(bdf, at, value))
    }
    fn write16(&mut self, bdf: u16, at: u16, value: u16) {
        each_host!(self, c => c.write16(bdf, at, value))
    }
    fn write8(&mut self, bdf: u16, at: u16, value: u8) {
        each_host!(self, c => c.write8(bdf, at, value))
    }
    fn allocate_msi(&mut self, notification: Handle, bits: u64) -> sys::Result<(u64, u16)> {
        each_host!(self, c => c.allocate_msi(notification, bits))
    }
    fn release_msi(&mut self) -> sys::Result<()> {
        each_host!(self, c => c.release_msi())
    }
    fn unassigned(&self) -> bool {
        each_host!(self, c => c.unassigned())
    }
    fn wired(&self) -> bool {
        each_host!(self, c => c.wired())
    }
    fn bind_line(&mut self, bdf: u16, notification: Handle, bits: u64) -> sys::Result<Handle> {
        each_host!(self, c => c.bind_line(bdf, notification, bits))
    }
    fn stopped(&mut self, bdf: u16, command: u32) -> u32 {
        each_host!(self, c => c.stopped(bdf, command))
    }
    fn driver_bits(&self) -> u32 {
        each_host!(self, c => c.driver_bits())
    }
    fn io_space(&self) -> Option<Handle> {
        each_host!(self, c => c.io_space())
    }
    fn sizes_decoding(&self) -> bool {
        each_host!(self, c => c.sizes_decoding())
    }
}
