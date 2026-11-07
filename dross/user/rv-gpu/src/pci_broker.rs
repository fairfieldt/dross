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
        });
        *registry = Some(Arc::downgrade(&owner));
        Self(owner)
    }
    pub fn lock(&self) -> MutexGuard<'_, Host> {
        self.0.host.lock()
    }
    // The GPU uses polled fences. USB alone owns the MSI receiver; keep its
    // status pointer valid through the broker's shared mapping lifetime.
    pub fn msi_status_address(&self) -> u64 {
        self.0.dbi.base + 0x830
    }
    pub fn read_msi(&self, offset: u32) -> u32 {
        assert!((0x820..=0x830).contains(&offset));
        self.0.dbi.read(offset)
    }
    pub fn write_msi(&self, offset: u32, value: u32) {
        assert!((0x820..=0x830).contains(&offset));
        self.0.dbi.write(offset, value);
    }
}
