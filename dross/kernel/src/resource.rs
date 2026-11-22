//! Resources: the right to reach a range of something the kernel guards. init gets one root of each kind and
//! hands out narrower ones (`RESOURCE_SUB`).

use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use dross_abi::Error;
use spin::Mutex;

/// Live MSIs by their number in the Irq resource space, sorted: a resource lets its holders have one live MSI per
/// number it covers, so `RESOURCE_SUB` hands out a quota. An entry goes with its interrupt, noticed at the next
/// allocation.
static MSIS: Mutex<Vec<(u64, Weak<crate::irq::Interrupt>)>> = Mutex::new(Vec::new());

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// Physical address ranges outside RAM (device registers, firmware tables): `MEM_PHYSICAL`.
    Physical,
    /// I/O ports: `IOPORT_ENABLE`.
    IoPort,
    /// Platform interrupt sources (wired), or MSI allocation authority on x86.
    Irq,
    /// x86 wired interrupt lines: the I/O APICs' GSIs (`IRQ_BIND`).
    Gsi,
    /// The IOMMU: attaching devices to DMA domains.
    Iommu,
    /// A device/stream group on an SoC, without a PCI BDF namespace.
    SocDma,
    /// Exact fixed kernel platform-power profile; no root or arbitrary vote interface.
    PlatformPower,
    /// Explicit trust in a coherent bus master without DMA address isolation.
    /// Allocation backing is retained until authorized, quiescent reclamation.
    PhysicalDma,
    /// One nonzero allocation-custody scope for a trusted coherent DMA owner.
    /// Not an IOMMU: its owner enforces device/client address-space isolation.
    /// There is no root grant; the platform issues only exact scopes (size 1).
    PrivateDma,
    /// Exact platform-issued maintenance scope. This permits only its fixed
    /// privileged translation invalidate, not DMA allocation or IOMMU mappings.
    DeviceMaintenance,
    /// Exact platform-issued T8112 GPU timestamp scope. There is no root grant;
    /// it permits only a read of physical-counter nanoseconds, not controls.
    DeviceTimestamp,
    /// One exact fixed actuator scope; no root/sub/raw MMIO/DMA/IRQ authority.
    AudioCutoff,
    /// Fixed SID2 deny-only operation; no root/sub/MMIO/DMA/IRQ authority.
    SioAdmacDeny,
    /// Exact one-use initial-boot all-stream PCIe deny-only factory.
    PcieColdDeny,
    /// Fixed platform-issued GPU PAS13 authentication. No root resource,
    /// physical mapping, caller-selected PAS ID or raw secure-call authority.
    GpuZapAuth,
    /// The IPA's one PAS15 load of the pinned stock `ipa_fws` (base 1, size 1; IPA_FIRMWARE): no root, no
    /// caller-selected PAS id, region, metadata address or SMC. Only the IPA lease's holder may present it.
    IpaFirmware,
    /// The modem's firmware files: MEM_SEAL_FIRMWARE only (the modem itself starts through `SecureFirmware`).
    MssStart,
    /// One fixed copied ADSP metadata inventory. No power, PAS, mapping,
    /// caller-selected SMEM host/range or transport authority.
    AdspInventory,
    /// Fixed PAS1 shutdown only. No generic PAS, DSP/SMEM or START authority.
    AdspPrepare,
    AdspStart,
    /// A flat range (`slave << 16 | address`) of SPMI PMIC registers readable through `PMIC`.
    PmicRead,
    /// A named PMIC control profile (base = profile number, size 1); see `dross_abi::pmic::control`.
    PmicControl,
    /// A remote processor's SecureFirmware (base = `dross_abi::secure_firmware::MSS`, size 1): opens its session; or
    /// WLAN's (base `WLAN`), whose two operations run on the modem's session.
    SecureFirmware,
    /// The SoC-global parts of Qualcomm IPC for one remote (base = its SMEM host, size 1): the doorbell, SMEM items.
    QcomIpc,
    /// Reset, power off, ending a QEMU run.
    System,
}

pub struct Resource {
    pub kind: Kind,
    pub base: u64,
    pub size: u64,
}

impl Resource {
    pub const fn root(kind: Kind, size: u64) -> Resource {
        Resource { kind, base: 0, size }
    }

    pub fn covers(&self, base: u64, size: u64) -> bool {
        base >= self.base && base.checked_add(size).is_some_and(|e| e <= self.base + self.size)
    }

    pub fn sub(&self, base: u64, size: u64) -> Result<Resource, Error> {
        if matches!(self.kind,Kind::AudioCutoff|Kind::SioAdmacDeny|Kind::PcieColdDeny
            |Kind::AdspPrepare|Kind::AdspStart|Kind::PmicControl|Kind::IpaFirmware
            |Kind::SecureFirmware|Kind::QcomIpc) { return Err(Error::AccessDenied); }
        if size == 0 || !self.covers(base, size) {
            return Err(Error::OutOfRange);
        }
        Ok(Resource { kind: self.kind, base, size })
    }

    /// Counts `irq` against this Irq resource's range: `NoResources` once it has one live MSI per number it covers.
    pub fn charge_msi(&self, irq: &Arc<crate::irq::Interrupt>) -> Result<(), Error> {
        if self.kind != Kind::Irq {
            return Err(Error::WrongType);
        }
        let mut msis = MSIS.lock();
        msis.retain(|(_, live)| live.strong_count() != 0);
        let end = self.base + self.size;
        let first = msis.partition_point(|&(number, _)| number < self.base);
        let mut number = self.base;
        let mut at = first;
        while at < msis.len() && msis[at].0 == number {
            number += 1;
            at += 1;
        }
        if number >= end {
            return Err(Error::NoResources);
        }
        msis.try_reserve(1).map_err(|_| Error::NoMemory)?;
        msis.insert(at, (number, Arc::downgrade(irq)));
        Ok(())
    }

    pub fn check(&self, kind: Kind, base: u64, size: u64) -> Result<(), Error> {
        if self.kind != kind {
            return Err(Error::WrongType);
        }
        if !self.covers(base, size) {
            return Err(Error::AccessDenied);
        }
        Ok(())
    }

    pub fn private_dma_domain(&self) -> Result<u64, Error> {
        if self.kind != Kind::PrivateDma {
            return Err(Error::WrongType);
        }
        if self.base == 0 || self.size != 1 {
            return Err(Error::AccessDenied);
        }
        Ok(self.base)
    }

    pub fn device_maintenance_scope(&self) -> Result<u64, Error> {
        if self.kind != Kind::DeviceMaintenance {
            return Err(Error::WrongType);
        }
        if self.base == 0 || self.size != 1 {
            return Err(Error::AccessDenied);
        }
        Ok(self.base)
    }

    pub fn sio_admac_deny_scope(&self)->Result<u64,Error>{
        if self.kind!=Kind::SioAdmacDeny{return Err(Error::WrongType)}
        if self.base!=dross_abi::sio_admac_deny::SCOPE||self.size!=1{return Err(Error::AccessDenied)}Ok(self.base)
    }

    pub fn audio_cutoff_scope(&self)->Result<u64,Error>{
        if self.kind!=Kind::AudioCutoff{return Err(Error::WrongType)}
        let admitted=matches!(self.base,dross_abi::audio_cutoff::NATIVE_LOW_SCOPE|dross_abi::audio_cutoff::NATIVE_MUTED_INIT_SCOPE);
        #[cfg(feature="audio-cutoff-fixture")]
        let admitted=admitted||matches!(self.base,dross_abi::audio_cutoff::FIXTURE_SCOPE|dross_abi::audio_cutoff::FIXTURE_OWNER_SCOPE|dross_abi::audio_cutoff::FIXTURE_CLOSE_SCOPE);
        if !admitted||self.size!=1{return Err(Error::AccessDenied)}Ok(self.base)
    }
    pub fn device_timestamp_scope(&self) -> Result<u64, Error> {
        if self.kind != Kind::DeviceTimestamp {
            return Err(Error::WrongType);
        }
        if self.base != 0x8112 || self.size != 1 {
            return Err(Error::AccessDenied);
        }
        Ok(self.base)
    }
}
