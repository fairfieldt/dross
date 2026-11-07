//! One FU740 configuration owner shared by the native GPU and USB services.
//! A config transaction temporarily retargets one iATU aperture; every user
//! therefore locks the same Host, rather than creating independent claims.
use super::*;
use alloc::sync::{Arc, Weak};
use dross_rt::sync::{Mutex, MutexGuard};
struct Owner {
    host: Mutex<Host>,
    dbi: Mapping,
    _config: Mapping,
    msi: Mutex<Option<Receiver>>,
}
const MSI_VECTORS: usize = 32;
const ADDRESS_LOW: u32 = 0x820;
const ADDRESS_HIGH: u32 = 0x824;
const ENABLE: u32 = 0x828;
const MASK: u32 = 0x82c;
const STATUS: u32 = 0x830;
// The demultiplexer's own notification: bit 0 is the PLIC source.
const STOP: u64 = 2;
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
pub(super) fn assign_windows(boot: &Bootstrap, host: &mut Host) {
    let windows: Vec<(u64, u64)> = (0..boot.value_u64("windows").unwrap())
        .map(|i| (boot.value_u64(&format!("bus-window/{i}")).unwrap(), pair(boot, &format!("window/{i}")).1))
        .collect();
    match pcid::assign::assign_missing(host, &windows) {
        Ok(true) => println!("rv-gpu: firmware PCI assignment incomplete; assigned natively"),
        Ok(false) => println!("rv-gpu: firmware PCI assignment complete"),
        Err(error) => panic!("PCI memory assignment: {error:?}"),
    }
}
#[derive(Clone)]
pub struct PciBroker(Arc<Owner>);
impl PciBroker {
    pub(super) fn from_claimed(host: Host, dbi: Mapping, config: Mapping) -> Self {
        let mut registry = OWNER.lock();
        assert!(
            registry.as_ref().and_then(Weak::upgrade).is_none(),
            "one PCI config owner"
        );
        let owner = Arc::new(Owner {
            host: Mutex::new(host),
            dbi,
            _config: config,
            msi: Mutex::new(None),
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
        let (dbi_phys, dbi_len) = pair(boot, "dbi");
        let (config_phys, config_len) = pair(boot, "config");
        let dbi = Mapping::new(
            boot.handle("resource/dbi").unwrap(),
            dbi_phys,
            dbi_len,
            true,
        );
        let config = Mapping::new(
            boot.handle("resource/config").unwrap(),
            config_phys,
            config_len,
            true,
        );
        let mut host = unsafe { Host::claim(dbi.base, config.base, config_phys) }.unwrap();
        assign_windows(boot, &mut host);
        let owner = Arc::new(Owner {
            host: Mutex::new(host),
            dbi,
            _config: config,
            msi: Mutex::new(None),
        });
        *registry = Some(Arc::downgrade(&owner));
        Self(owner)
    }
    pub fn lock(&self) -> MutexGuard<'_, Host> {
        self.0.host.lock()
    }
    /// Route the next free vector to `notification` with `bits`. The first
    /// vector claims the receiver and PLIC source; the last release restores
    /// them. The caller keeps `notification` open until it releases the vector.
    pub fn msi_vector(&self, boot: &Bootstrap, notification: Handle, bits: u64) -> sys::Result<MsiVector> {
        let mut msi = self.0.msi.lock();
        if msi.is_none() {
            *msi = Some(self.claim_receiver(boot)?);
        }
        let receiver = msi.as_ref().unwrap();
        let mut clients = receiver.clients.lock();
        let index = clients.iter().position(Option::is_none).ok_or(dross_rt::Error::NoMemory)?;
        clients[index] = Some((notification, bits));
        let bit = 1u32 << index;
        self.0.dbi.write(STATUS, bit);
        self.0.dbi.write(ENABLE, self.0.dbi.read(ENABLE) | bit);
        self.0.dbi.write(MASK, self.0.dbi.read(MASK) & !bit);
        Ok(MsiVector { broker: self.clone(), index: index as u32, address: receiver.physical, data: index as u16 })
    }
    fn claim_receiver(&self, boot: &Bootstrap) -> sys::Result<Receiver> {
        let dbi = &self.0.dbi;
        let saved = [dbi.read(ADDRESS_LOW), dbi.read(ADDRESS_HIGH), dbi.read(ENABLE), dbi.read(MASK)];
        assert_eq!(saved[2], 0, "MSI receiver must be unowned");
        let authority = boot.handle("resource/dma-physical").ok_or(dross_rt::Error::NotFound)?;
        let source = boot.value_u64("pcie-msi").ok_or(dross_rt::Error::NotFound)? as u32;
        let resource = boot.handle("resource/pcie-msi").ok_or(dross_rt::Error::NotFound)?;
        let (target, physical) = sys::dma_buffer_create(authority, 4096)?;
        dbi.write(ENABLE, 0);
        dbi.write(MASK, u32::MAX);
        dbi.write(STATUS, u32::MAX);
        dbi.write(ADDRESS_LOW, physical as u32);
        dbi.write(ADDRESS_HIGH, (physical >> 32) as u32);
        let notification = sys::notify_create()?;
        let irq = sys::irq_bind(resource, source, notification, 1, 0)?;
        let clients = Arc::new(Mutex::new([None; MSI_VECTORS]));
        let worker = {
            let clients = clients.clone();
            let owner = self.0.clone();
            dross_rt::thread::spawn_joinable(dross_rt::thread::ANY_CPU, move || {
                demultiplex(owner, clients, notification, irq);
            })
            .map_err(|_| dross_rt::Error::NoMemory)?
        };
        Ok(Receiver { clients, notification, worker, irq, authority, target, physical, saved })
    }
    fn release_vector(&self, index: u32) {
        let mut msi = self.0.msi.lock();
        let receiver = msi.as_ref().expect("MSI receiver");
        let bit = 1u32 << index;
        let dbi = &self.0.dbi;
        dbi.write(MASK, dbi.read(MASK) | bit);
        dbi.write(ENABLE, dbi.read(ENABLE) & !bit);
        dbi.write(STATUS, bit);
        let idle = {
            let mut clients = receiver.clients.lock();
            clients[index as usize] = None;
            clients.iter().all(Option::is_none)
        };
        if !idle {
            return;
        }
        let receiver = msi.take().unwrap();
        sys::notify_signal(receiver.notification, STOP).unwrap();
        receiver.worker.join().expect("MSI demultiplexer quiescence");
        sys::close(receiver.irq).unwrap();
        sys::close(receiver.notification).unwrap();
        for (offset, value) in [ADDRESS_LOW, ADDRESS_HIGH, ENABLE, MASK].into_iter().zip(receiver.saved) {
            dbi.write(offset, value);
        }
        sys::dma_buffer_reclaim(receiver.authority, receiver.target).unwrap();
        sys::close(receiver.target).unwrap();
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
            let status = owner.dbi.read(STATUS);
            // Clearing before signaling means an MSI that follows the client's
            // drain sets status again and keeps the source asserted.
            owner.dbi.write(STATUS, status);
            let clients = clients.lock();
            for (index, client) in clients.iter().enumerate() {
                if status & (1 << index) != 0 {
                    if let Some((target, bits)) = client {
                        sys::notify_signal(*target, *bits).expect("MSI client notification");
                    }
                }
            }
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
impl pcid::function::ConfigSpace for MsiConfig {
    fn read32(&mut self, bdf: u16, at: u16) -> u32 { self.broker.lock().read32(bdf, at).unwrap_or(u32::MAX) }
    fn write32(&mut self, bdf: u16, at: u16, value: u32) { let _ = self.broker.lock().write32(bdf, at, value); }
    fn write16(&mut self, bdf: u16, at: u16, value: u16) { let _ = self.broker.lock().write16(bdf, at, value); }
    fn allocate_msi(&mut self, notification: Handle, bits: u64) -> sys::Result<(u64, u16)> {
        if self.vector.is_some() { return Err(dross_rt::Error::Busy); }
        let vector = self.broker.msi_vector(&self.boot, notification, bits)?;
        let route = (vector.address, vector.data);
        self.vector = Some(vector);
        Ok(route)
    }
    fn release_msi(&mut self) -> sys::Result<()> {
        if let Some(vector) = self.vector.take() { vector.release(); }
        Ok(())
    }
}
