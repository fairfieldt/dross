//! Source attestation, private backing, authenticated MSS and WLFW start-up to FW_READY, in two parts: the NV
//! snapshot sealed as RMTFS backing by the UFS owner, which holds the UFS lease and the Apps/UFS domain as the RMTFS
//! publisher requires (`nv_backing`, run by ufsd), and the modem started with that backing by its owner
//! (`start_with_backing`, run by phone-modemd). The standalone checker ufsd-sdm845-rmtfs-wlfw-check runs both.
use crate::{
    hci::Hci,
    native::{Buffer, Registers},
    probe::{CONTROL_BYTES, NvInventory, NvSnapshot, NvStaging, PAYLOAD_BLOCKS},
};
use dross_rt::bootstrap::Bootstrap;
use dross_rt::pci::DmaSpace;
use dross_rt::{Handle, println, sys};

/// The grants and firmware modules the flow takes from the bootstrap, all plain handles.
#[derive(Clone, Copy)]
pub struct Inputs {
    mss_power: Handle,
    start_mss: Handle,
    discover: Handle,
    mba: Handle,
    bundle: Handle,
    wlan: Handle,
    board: Handle,
}
/// The three immutable firmware objects the modem start-up takes: boot modules,
/// or copies sealed from the modem partition (`modem_load`).
#[derive(Clone, Copy)]
pub struct Firmware {
    pub mba: Handle,
    pub bundle: Handle,
    pub wlan: Handle,
}
impl Firmware {
    /// The boot modules, when the image carries them.
    pub fn from_boot(boot: &Bootstrap) -> Option<Self> {
        Some(Self {
            mba: boot.handle("firmware/mba")?,
            bundle: boot.handle("firmware/modem-bundle")?,
            wlan: boot.handle("firmware/wlanmdsp")?,
        })
    }
}
impl Inputs {
    /// The exact publisher schema and every handle, or None.
    pub fn from_boot(boot: &Bootstrap) -> Option<Self> {
        Self::with_firmware(boot, Firmware::from_boot(boot)?)
    }
    /// The grants and board data from the bootstrap, the firmware from `firmware`.
    /// The same grants with other firmware, for firmware read after the grants were taken.
    pub fn firmware(self, firmware: Firmware) -> Self {
        Self { mba: firmware.mba, bundle: firmware.bundle, wlan: firmware.wlan, ..self }
    }
    pub fn with_firmware(boot: &Bootstrap, firmware: Firmware) -> Option<Self> {
        Some(Self {
            mss_power: boot.handle("resource/qcom-mss-power")?,
            start_mss: boot.handle("resource/qcom-mss-start")?,
            discover: boot.handle("resource/qcom-wlfw-discovery")?,
            mba: firmware.mba,
            bundle: firmware.bundle,
            wlan: firmware.wlan,
            board: boot.handle("firmware/bdwlan")?,
        })
    }
}

/// The RMTFS publisher grant, if the bootstrap gives it with the exact schema this code was written for.
pub fn publisher(boot: &Bootstrap) -> Option<Handle> {
    if boot.value_u64("qcom-rmtfs-publisher-schema") != Some(1) || boot.value_u64("qcom-rmtfs-snapshot-bytes") != Some(6422528) {
        return None;
    }
    boot.handle("resource/qcom-rmtfs-publisher")
}

/// A WLFW session at FW_READY, with what it needs kept alive.
pub struct Started {
    pub session: Handle,
    /// Boot clock when the flow began, for elapsed times.
    pub start: u64,
    _mss_lease: Handle,
    _backing: Handle,
}

/// The NV snapshot's part of start-up, done by the UFS owner (ufsd on the phones, or the standalone checker): RMTFS
/// bound to the caller's UFS lease and Apps/UFS domain, LUN 5's NV blocks captured into `staging` and sealed as
/// private RMTFS backing. The kernel keeps the issuer bound to this process; the backing it returns may be sent to
/// the modem's owner, which starts the modem with it (`start_with_backing`). `staging` must be allocated before any UFS
/// DMA; `lease` is the UFS lease `hci` was made under; `control` is memory in `domain`, that lease holder's Apps/UFS
/// domain, and the controller is idle.
pub fn nv_backing(
    grant: Handle,
    staging: NvStaging,
    lease: Handle,
    hci: Hci<Registers>,
    control: Buffer,
    domain: Handle,
) -> Result<Handle, Backing> {
    let start = sys::clock();
    let issuer = sys::rmtfs_publisher_bind(grant, lease, domain).map_err(|e| {
        println!("RMTFS bind refused {e:?}");
        Backing::Refused("bind")
    })?;
    let inventory = NvInventory::attach(hci, control).map_err(|_| Backing::Uncertain)?;
    let mut snapshot = NvSnapshot::new(inventory, staging);
    if snapshot.capture().is_err() {
        let stop = snapshot.stop_and_zero();
        println!("RMTFS source blocks={} stop={stop:?}", snapshot.blocks());
        return Err(if stop.is_ok() { Backing::Refused("capture") } else { Backing::Uncertain });
    }
    let blocks = snapshot.blocks();
    let backing = match snapshot.seal_backing(issuer) {
        Ok(v) => v,
        Err(e) => {
            println!("RMTFS seal refused {e:?}; blocks={blocks}");
            // The lists were stopped before the seal was asked for; a failed stop is Busy.
            return Err(if e == dross_rt::Error::Busy { Backing::Uncertain } else { Backing::Refused("seal") });
        }
    };
    drop(snapshot);
    let sealed_ns = sys::clock().saturating_sub(start);
    println!("RMTFS sealed blocks={blocks} elapsed_ns={sealed_ns}");
    if blocks != PAYLOAD_BLOCKS || sealed_ns > 4_000_000_000 {
        let _ = sys::close(backing);
        return Err(Backing::Refused("sealed late or short"));
    }
    Ok(backing)
}

/// Why `nv_backing` gave no backing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backing {
    /// Refused with the controller stopped and its state known (RMTFS allows one attempt per boot).
    Refused(&'static str),
    /// The controller may still own DMA memory: keep everything until reset.
    Uncertain,
}

/// The modem's part: MSS power, MSS start with the sealed firmware and WLFW start-up to FW_READY, using `backing`
/// (from `nv_backing`, in this process or another). After a failure that may have left the modem owning memory,
/// `retain` is called and never returns.
pub fn start_with_backing(inputs: &Inputs, backing: Handle, retain: fn() -> !) -> Option<Started> {
    let start = sys::clock();
    let mss_lease = match sys::platform_power_acquire(inputs.mss_power) {
        Ok(h) => h,
        Err(e) => {
            println!("RMTFS MSS power {e:?}");
            retain()
        }
    };
    if let Err(e) = sys::mss_start(inputs.start_mss, inputs.mba, inputs.bundle) {
        println!("RMTFS MSS startup {e:?}");
        retain()
    }
    // Discovery, then WLFW start-up to FW_READY, inside the same finite window.
    let result = sys::wlfw_discover(inputs.discover, inputs.wlan, backing, inputs.board);
    println!("RMTFS genuine files/WLFW {result:?} elapsed_ns={}", sys::clock().saturating_sub(start));
    let Ok(session) = result else { retain() };
    Some(Started { session, start, _mss_lease: mss_lease, _backing: backing })
}

/// Both parts in one process, for the standalone checker (ufsd-sdm845-rmtfs-wlfw-check), which holds every grant.
pub fn start(
    inputs: &Inputs,
    grant: Handle,
    staging: NvStaging,
    lease: Handle,
    registers: Registers,
    space: &mut DmaSpace,
    retain: fn() -> !,
) -> Option<Started> {
    let Ok(control) = Buffer::new(space, CONTROL_BYTES) else { return None };
    match nv_backing(grant, staging, lease, Hci::new(registers), control, space.domain()) {
        Ok(backing) => start_with_backing(inputs, backing, retain),
        Err(Backing::Refused(_)) => None,
        Err(Backing::Uncertain) => retain(),
    }
}

/// The Wi-Fi gate's last step: copy engines, HTC and WMI in their own watchdog window after mission mode, and a scan.
/// `key` is an image's network key module (tools/wifi-key-image.py). Ok(()) once the session is closed; after a
/// failure the copy engines may own retained buffers, so `retain` is called.
pub fn wlan(started: Started, key: Option<Handle>, retain: fn() -> !) {
    let result = match key {
        Some(key) => sys::wlan_start_with_key(started.session, key),
        None => sys::wlan_start(started.session),
    };
    println!("RMTFS WLAN start {result:?} elapsed_ns={}", sys::clock().saturating_sub(started.start));
    match result {
        Ok(_) => {
            let _ = sys::close(started.session);
        }
        Err(_) => retain(),
    }
}
