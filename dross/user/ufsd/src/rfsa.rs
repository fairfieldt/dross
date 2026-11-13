//! Source attestation, private backing, authenticated MSS and WLFW start-up to FW_READY, for the standalone checker
//! (ufsd-sdm845-rmtfs-wlfw-check) and for dwc3d, which runs it after its USB console is up. The caller holds the UFS
//! lease and its Apps/UFS domain; everything here stays in the calling process, as the RMTFS publisher requires.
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
    grant: Handle,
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
        if boot.value_u64("qcom-rmtfs-publisher-schema") != Some(1)
            || boot.value_u64("qcom-rmtfs-snapshot-bytes") != Some(6422528)
        {
            return None;
        }
        Some(Self {
            grant: boot.handle("resource/qcom-rmtfs-publisher")?,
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

/// A WLFW session at FW_READY, with what it needs kept alive.
pub struct Started {
    pub session: Handle,
    /// Boot clock when the flow began, for elapsed times.
    pub start: u64,
    _mss_lease: Handle,
    _issuer: Handle,
    _backing: Handle,
}

/// Seal, MSS start and WLFW start-up. `staging` must be allocated before any UFS DMA; `lease` is the UFS lease
/// `registers` was made under; `space` is that lease holder's Apps/UFS domain. After a failure that may have left DMA
/// or a peer owning memory, `retain` is called and never returns. None only before any DMA was requested.
pub fn start(
    inputs: &Inputs,
    staging: NvStaging,
    lease: Handle,
    registers: Registers,
    space: &mut DmaSpace,
    retain: fn() -> !,
) -> Option<Started> {
    let control = Buffer::new(space, CONTROL_BYTES).ok()?;
    let start = sys::clock();
    let issuer = match sys::rmtfs_publisher_bind(inputs.grant, lease, space.domain()) {
        Ok(v) => v,
        Err(e) => {
            println!("RMTFS bind refused {e:?}");
            retain()
        }
    };
    let inventory = match NvInventory::attach(Hci::new(registers), control) {
        Ok(v) => v,
        Err(_) => retain(),
    };
    let mut snapshot = NvSnapshot::new(inventory, staging);
    if snapshot.capture().is_err() {
        let stop = snapshot.stop_and_zero();
        println!("RMTFS source blocks={} stop={stop:?}", snapshot.blocks());
        retain()
    }
    let blocks = snapshot.blocks();
    let backing = match snapshot.seal_backing(issuer) {
        Ok(v) => v,
        Err(e) => {
            println!("RMTFS seal refused {e:?}; blocks={blocks}");
            retain()
        }
    };
    drop(snapshot);
    let sealed_ns = sys::clock().saturating_sub(start);
    println!("RMTFS sealed blocks={blocks} elapsed_ns={sealed_ns}");
    if blocks != PAYLOAD_BLOCKS || sealed_ns > 4_000_000_000 {
        retain()
    }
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
    Some(Started { session, start, _mss_lease: mss_lease, _issuer: issuer, _backing: backing })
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
