// SPDX-License-Identifier: GPL-2.0-only
//! The IPA v3.5.1 platform resources of the OnePlus 6/6T (SDM845), for the user-space IPA service: what the
//! kernel admits from the handed device tree, what it hands out as fixed grants, and the one PAS15 load of the
//! pinned stock `ipa_fws`.
//!
//! The IPA is a new device in the Dross pattern (PHONE-KERNEL-DRIVERS.md): the kernel keeps what needs EL1 or is
//! shared with its own users, and the driver in user space owns the rest.
//!
//! * Admission (`admit`) is FDT-only: the exact `qcom,sdm845-ipa` node, its three register windows, its two
//!   GIC SPIs with their trigger types, its two Apps-SMMU streams, its `qcom,gsi-loader = "self"` (this phone's:
//!   the AP loads the GSI firmware), the `ipa_fw_mem` reservation its `memory-region` names and the `ipa` SMP2P
//!   pair. Nothing is read or written here.
//! * Power: `qcom_platform::ipa::IpaPower` (profile 9, coordinator `Profile::Ipa`): the IP0 clock and the nine
//!   BCMs of the three interconnect paths at the boot floor. The lease is acquired through PLATFORM_POWER_ACQUIRE
//!   like every other profile, and the service holds it for the session.
//! * DMA: two private Apps-SMMU banks would be possible (streams 0x720 and 0x722); this owner registers and
//!   grants the AP endpoints' 0x720 only. The microcontroller's 0x722 bank is deliberately not installed: the
//!   modem loads the uC firmware, and Dross's minimal packet path (four endpoints, empty tables, no offload)
//!   never commands the uC, so its stream is left exactly as firmware left it. Granting a bank nothing drives
//!   would be an option without a use.
//! * Registers and interrupts: three `Kind::Physical` windows (`ipa-reg` 0x1e40000+0x7000, `ipa-shared`
//!   0x1e47000+0x2000, `gsi` 0x1e04000+0x2c000) and one `Kind::Irq` resource per SPI (311 edge-rising, 432
//!   level-high). Both are mapped or bound only by the service, and the power profile is its lease.
//! * IMEM: the IPA reaches a 8 KiB window of on-SoC IMEM through the Apps SMMU with the AP's credentials, at its
//!   own physical address (the stock tree's `ipa_smmu_ap` `qcom,additional-mapping = <0x146bd000 0x146bd000
//!   0x2000>`; Linux `ipa_mem.c` `ipa_imem_init` maps `phys -> phys` for the same reason). The service gets a
//!   read/write device view of that window and its device address, and maps it identity in its own domain. The
//!   SMEM item the modem's tables live in (item 497, 8 KiB) is not handed out yet: it is a RAM allocation, and a
//!   physical address of RAM is not something this kernel gives to a driver (see the module's gap note).
//! * Firmware: one `Kind::IpaFirmware` authority (base 1, size 1) lets its holder — the process holding the IPA
//!   lease — present the pinned image once. The kernel checks the bytes against the pin, stages the segments into
//!   `ipa_fw_mem` and issues InitImage, MemSetup and AuthAndReset with the fixed PAS15 descriptors. After a
//!   definitive AuthAndReset the image may be presented again (the service restarts with its handoff) but never
//!   reloaded: the slot keeps what was authenticated.
//!
//! Evidence: `results/cell-2250/ipa-platform/FIRMWARE.md` (the extracted stock image and hashes) and
//! `results/cell-2250/ipa-platform/ipa-firmware-plan.txt` (both shipped forms planning identically).
#[path = "qcom_ipa_model.rs"]
mod model;
use super::qcom_scm::Engine;
use crate::{memory::Memory, process::Process, resource::{Kind, Resource}};
use alloc::{sync::Arc, vec::Vec};
use core::sync::atomic::{AtomicU8, Ordering};
use dross_abi::Error;
use qcom_mdt::{Plan, Region, scm::State};
use spin::Mutex;

/// The authority's fixed base and size (`@resource/qcom-ipa-firmware`): no caller-selected PAS id or region.
const AUTHORITY: u64 = 1;
/// One bounded load: three SMCs and one staged copy, with the same 2 s bound the PAS13 session uses.
const SESSION_NS: u64 = 2_000_000_000;
const FRESH: u8 = 0;
const PREPARING: u8 = 1;
const AUTHENTICATED: u8 = 2;
const QUARANTINED: u8 = 3;
static SLOT: AtomicU8 = AtomicU8::new(FRESH);
static DESCRIPTOR: Mutex<Option<Descriptor>> = Mutex::new(None);
static AUTHENTICATED_IMAGE: Mutex<Option<ImagePin>> = Mutex::new(None);
struct Descriptor {
    _private: (),
}
/// What was authenticated: the exact length and digest, so a restart presents the same image and nothing else.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ImagePin {
    bytes: u64,
    sha256: [u8; 32],
}
struct PinnedSession {
    _image: Arc<Memory>,
    metadata: Arc<Memory>,
    plan: Plan,
    deadline: u64,
}
/// `compatible`, `reg` and `interrupts` of the stock node, exactly. A tree that differs is refused whole.
const WINDOWS: [(&str, u64, u64); 3] =
    [("ipa-reg", 0x01e4_0000, 0x7000), ("ipa-shared", 0x01e4_7000, 0x2000), ("gsi", 0x01e0_4000, 0x2c000)];
/// GIC SPIs 311 (edge rising) and 432 (level high), as `interrupt-names` "ipa" and "gsi".
const IRQS: [(u32, bool); 2] = [(311, true), (432, false)];
/// Apps-SMMU streams the node's `iommus` names: AP endpoints, microcontroller.
const STREAMS: [u32; 2] = [0x720, 0x722];
const IPA_FW_BASE: u64 = Region::IPA_FW.base;
const IPA_FW_SIZE: u64 = Region::IPA_FW.size;

fn compatible(n: &fdt::node::FdtNode<'_, '_>, name: &str) -> bool {
    n.compatible().is_some_and(|c| c.all().any(|s| s == name))
}
fn extent(n: &fdt::node::FdtNode<'_, '_>, index: usize, base: u64, size: u64) -> bool {
    n.reg().and_then(|mut r| r.nth(index)).is_some_and(|r| r.starting_address as u64 == base && r.size == Some(size as usize))
}
fn property<'a>(n: &fdt::node::FdtNode<'a, '_>, name: &str) -> Option<&'a [u8]> {
    n.property(name).map(|p| p.value)
}
fn string<'a>(n: &fdt::node::FdtNode<'a, '_>, name: &str) -> Option<&'a str> {
    n.property(name).and_then(|p| p.as_str())
}
/// The two GIC entries of `interrupts-extended`, `<&intc GIC_SPI n TYPE>` each: four cells, of which the specifier
/// (GIC_SPI, 0), the hwirq and the trigger type are checked. The SMP2P entries after them are three cells each and
/// belong to the modem link owner (qcom-ipc), so they are not parsed here.
fn gic_entries(n: &fdt::node::FdtNode<'_, '_>) -> Option<[(u32, u32); 2]> {
    let bytes = property(n, "interrupts-extended")?;
    // Two GIC entries (32 bytes) and two three-cell SMP2P entries (24 bytes): 56 bytes, and nothing else.
    if bytes.len() != 56 {
        return None;
    }
    let mut entries = [(0u32, 0u32); 2];
    for (index, entry) in entries.iter_mut().enumerate() {
        let at = index * 16;
        if u32::from_be_bytes(bytes[at + 4..at + 8].try_into().ok()?) != 0 {
            return None;
        }
        *entry = (
            u32::from_be_bytes(bytes[at + 8..at + 12].try_into().ok()?),
            u32::from_be_bytes(bytes[at + 12..at + 16].try_into().ok()?),
        );
    }
    Some(entries)
}
/// `iommus` is `<&apps_smmu stream mask>` per entry; the phandle itself is checked by the caller's node search.
fn iommu_streams(n: &fdt::node::FdtNode<'_, '_>) -> Option<Vec<(u32, u32)>> {
    let bytes = property(n, "iommus")?;
    if bytes.len() % 12 != 0 {
        return None;
    }
    let mut entries = Vec::new();
    for cell in bytes.chunks_exact(12) {
        entries.push((
            u32::from_be_bytes(cell[4..8].try_into().ok()?),
            u32::from_be_bytes(cell[8..12].try_into().ok()?),
        ));
    }
    Some(entries)
}
/// Descriptor admission performs no MMIO, SMC, staging or power assertion.
pub(super) fn admit(fdt: &fdt::Fdt<'_>) -> bool {
    if !fdt.root().compatible().all().any(|s| s == "qcom,sdm845") {
        return false;
    }
    let Some(node) = fdt.all_nodes().find(|n| compatible(n, "qcom,sdm845-ipa")) else {
        return false;
    };
    if !WINDOWS.iter().enumerate().all(|(index, &(_, base, size))| extent(&node, index, base, size)) {
        crate::println!("qcom-ipa: register windows are not the stock three");
        return false;
    }
    // `<&intc GIC_SPI 311 IRQ_TYPE_EDGE_RISING>` and `<&intc GIC_SPI 432 IRQ_TYPE_LEVEL_HIGH>`: the fourth cell's
    // trigger type is what the kernel programs the GIC with before it grants the source, and it must be the type
    // Linux's sdm845.dtsi gives (IRQ_TYPE_EDGE_RISING is 1, IRQ_TYPE_LEVEL_HIGH is 4).
    let Some(gic) = gic_entries(&node) else {
        crate::println!("qcom-ipa: interrupts-extended is not two GIC entries and two SMP2P entries");
        return false;
    };
    if gic != IRQS.map(|(spi, edge)| (spi, if edge { 1 } else { 4 })) {
        crate::println!("qcom-ipa: interrupts are not SPI 311 edge-rising and 432 level-high");
        return false;
    }
    let Some(streams) = iommu_streams(&node) else {
        crate::println!("qcom-ipa: iommus unreadable");
        return false;
    };
    if streams != STREAMS.map(|s| (s, 0)).to_vec() {
        crate::println!("qcom-ipa: iommus are not streams 0x720 and 0x722 with mask 0");
        return false;
    }
    // This phone's AP loads the GSI firmware (qcom,gsi-loader = "self"), so PAS15 is the kernel's job.
    if string(&node, "qcom,gsi-loader") != Some("self") || property(&node, "modem-init").is_some() {
        crate::println!("qcom-ipa: not qcom,gsi-loader = \"self\"");
        return false;
    }
    // `memory-region` names `ipa_fw_mem` (0x8c400000+0x10000, no-map). The phandle is resolved through the
    // reserved-memory children, and the extent is the one the PAS15 descriptors use.
    let Some(phandle) = property(&node, "memory-region").and_then(|value| {
        value
            .get(..4)
            .map(|cell| u32::from_be_bytes(cell.try_into().unwrap()) as usize)
    }) else {
        crate::println!("qcom-ipa: no memory-region");
        return false;
    };
    let reserved = fdt.find_node("/reserved-memory").and_then(|parent| {
        parent.children().find(|n| {
            n.property("phandle").and_then(|p| p.as_usize()) == Some(phandle)
                && n.property("no-map").is_some()
                && extent(n, 0, IPA_FW_BASE, IPA_FW_SIZE)
        })
    });
    if reserved.is_none() {
        crate::println!("qcom-ipa: memory-region is not the no-map ipa_fw_mem reservation");
        return false;
    }
    // The `ipa` SMP2P pair, one entry each way (sdm845.dtsi ipa-ap-to-modem and ipa-modem-to-ap): the firmware
    // path below is complete without it, but the node is the stock one only if both directions exist.
    let mut out = false;
    let mut back = false;
    for node in fdt.all_nodes().filter(|n| string(n, "qcom,entry-name") == Some("ipa")) {
        out |= node.property("#qcom,smem-state-cells").is_some();
        back |= node.property("#interrupt-cells").is_some();
    }
    if !out || !back {
        crate::println!("qcom-ipa: the ipa SMP2P entry is missing a direction");
        return false;
    }
    let mut descriptor = DESCRIPTOR.lock();
    if descriptor.is_none() {
        *descriptor = Some(Descriptor { _private: () });
    }
    true
}

/// The Apps-SMMU group this owner registers: stream 0x720 only (see the module comment). Metadata only; it needs
/// the Apps/UFS group, whose installed domain proves the aperture.
pub(super) fn register() -> Result<u64, Error> {
    if DESCRIPTOR.lock().is_none() {
        return Err(Error::NotSupported);
    }
    crate::iommu::register_ipa(STREAMS[0])
}

/// IPA's IMEM window and its device address, which are the same: the stock tree's `ipa_smmu_ap`
/// `qcom,additional-mapping` maps 0x146bd000 at 0x146bd000 for 0x2000 bytes, and Linux `ipa_imem_init` maps
/// `phys` at `phys` through the IPA's domain for exactly this reason (the modem reads the same memory directly).
const IMEM: (u64, u64) = (0x146b_d000, 0x2000);

/// The register/IRQ/firmware/IMEM grants, for `qcom::resources`. Each is exact and carries no orientation beyond
/// its kind. The SMP2P `ipa` entry (the modem link owner's) and the SMEM item 497 (a RAM allocation, still a gap)
/// are not here.
pub(super) struct Grants {
    pub windows: [(u64, u64); 3],
    pub irqs: [(u32, bool); 2],
    pub dma: u64,
    /// `(base, size)`, mapped identity by the service: its device address equals its base.
    pub imem: (u64, u64),
}

pub(super) fn grants() -> Result<Grants, Error> {
    let dma = register()?;
    Ok(Grants {
        windows: WINDOWS.map(|(_, base, size)| (base, size)),
        irqs: IRQS,
        dma,
        imem: IMEM,
    })
}

fn map_error(error: qcom_mdt::Error) -> Error {
    match error {
        qcom_mdt::Error::Busy => Error::Busy,
        qcom_mdt::Error::Deadline => Error::TimedOut,
        qcom_mdt::Error::Uncertain => Error::AccessDenied,
        _ => Error::InvalidArgs,
    }
}

struct Reservation {
    committed: bool,
}
impl Reservation {
    fn claim() -> Result<Self, Error> {
        SLOT.compare_exchange(FRESH, PREPARING, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| Error::Busy)?;
        Ok(Self { committed: false })
    }
}
impl Drop for Reservation {
    fn drop(&mut self) {
        if !self.committed {
            SLOT.store(FRESH, Ordering::Release);
        }
    }
}

fn sha256(bytes: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher.finalize().into()
}

struct Native<'a> {
    session: &'a PinnedSession,
    issued: bool,
}
impl Native<'_> {
    fn deadline(&self) -> Result<(), Error> {
        if crate::time::now_ns() >= self.session.deadline {
            return Err(Error::TimedOut);
        }
        Ok(())
    }
}
impl model::Operations for Native<'_> {
    fn call(&mut self, request: qcom_mdt::scm::Request) -> Result<qcom_mdt::scm::Outcome, Error> {
        self.deadline()?;
        let now = crate::time::now_ns();
        // SAFETY: the caller holds the IPA lease, the image was pinned, planned against `ipa_fw_mem` and staged;
        // the metadata buffer below is uncached and charged to the kernel. The SMC is the fixed PAS15 descriptor
        // for this request, under the SCM serialization lane.
        let mut call = unsafe {
            Engine::begin(
                request,
                qcom_mdt::scm::IPA_PAS,
                self.session.metadata.clone(),
                (),
                now,
                self.session.deadline,
            )
        }
        .map_err(map_error)?;
        loop {
            self.deadline()?;
            // Commit before entering secure world: a stuck SMC retains the pins and closes the slot.
            let result = call.step(crate::time::now_ns());
            self.issued |= call.ever_issued();
            match result.map_err(map_error)? {
                State::Complete | State::Rejected(_) | State::NeverIssuedDeadline => {
                    return call.outcome().ok_or(Error::AccessDenied);
                }
                State::Quarantined => return Err(Error::AccessDenied),
                _ => crate::sched::preemption_window(),
            }
        }
    }
    fn stage(&mut self, plan: &Plan) -> Result<(), Error> {
        self.deadline()?;
        // Only this parsed image footprint is touched; the rest of the reservation is neither cleared nor used
        // as a staging or identity-DMA fallback.
        let at = unsafe { crate::paging::map_ipa_staging(plan.footprint)? };
        unsafe {
            core::ptr::write_bytes(at as *mut u8, 0, plan.footprint as usize);
        }
        for segment in &plan.segments {
            let offset = segment.destination.checked_sub(Region::IPA_FW.base).ok_or(Error::OutOfRange)?;
            unsafe {
                core::ptr::copy_nonoverlapping(segment.data.as_ptr(), (at + offset) as *mut u8, segment.data.len());
            }
        }
        crate::dma_noncached::barrier();
        for segment in &plan.segments {
            let offset = segment.destination - Region::IPA_FW.base;
            for (i, want) in segment.data.iter().enumerate() {
                if unsafe { ((at + offset + i as u64) as *const u8).read_volatile() } != *want {
                    return Err(Error::AccessDenied);
                }
            }
        }
        Ok(())
    }
    fn complete_after_definitive_auth(&mut self) -> Result<(), Error> {
        self.deadline()
    }
}

/// One PAS15 load of the pinned image, by the holder of the IPA firmware authority that also holds the IPA
/// lease. Returns Ok for the same image after a definitive authentication (a restarted service), and refuses
/// every other image or state.
pub(crate) fn authenticate(authority: &Resource, image: Arc<Memory>, process: &Arc<Process>) -> Result<(), Error> {
    if authority.kind != Kind::IpaFirmware {
        return Err(Error::WrongType);
    }
    if authority.base != AUTHORITY || authority.size != 1 {
        return Err(Error::AccessDenied);
    }
    if !image.is_immutable() || image.writable() {
        return Err(Error::AccessDenied);
    }
    if DESCRIPTOR.lock().is_none() {
        crate::println!("qcom-ipa: admission refused: fixed board/reservation descriptor unavailable");
        return Err(Error::NotSupported);
    }
    super::qcom_power::require_ipa_owner(process)?;
    if image.size() != (qcom_mdt::ipa_fws::IMAGE_BYTES as u64).next_multiple_of(4096) {
        return Err(Error::InvalidArgs);
    }
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(qcom_mdt::ipa_fws::IMAGE_BYTES).map_err(|_| Error::NoMemory)?;
    bytes.resize(qcom_mdt::ipa_fws::IMAGE_BYTES, 0);
    image.read(0, &mut bytes)?;
    let pin = ImagePin { bytes: qcom_mdt::ipa_fws::IMAGE_BYTES as u64, sha256: sha256(&bytes) };
    if pin.sha256 != qcom_mdt::ipa_fws::SHA256 {
        crate::println!("qcom-ipa: the image is not the pinned stock ipa_fws");
        return Err(Error::AccessDenied);
    }
    match SLOT.load(Ordering::Acquire) {
        AUTHENTICATED => {
            // The same image already authenticated: whatever runs next (a restarted service) proceeds without
            // a second TrustZone load, which cannot be undone anyway.
            return if AUTHENTICATED_IMAGE.lock().as_ref().is_some_and(|old| *old == pin) {
                Ok(())
            } else {
                Err(Error::Busy)
            };
        }
        FRESH => {}
        _ => return Err(Error::Busy),
    }
    let plan = qcom_mdt::ipa_fws::validate(&bytes).map_err(|_| Error::InvalidArgs)?;
    let metadata = Arc::new(Memory::dma_noncached(model::METADATA_ALLOCATION)?);
    metadata.write(0, &plan.metadata)?;
    let address = metadata.dma_noncached_physical().ok_or(Error::AccessDenied)?;
    let deadline = crate::time::now_ns().checked_add(SESSION_NS).ok_or(Error::OutOfRange)?;
    let session = PinnedSession { _image: image, metadata, plan, deadline };
    let mut reservation = Reservation::claim()?;
    let mut native = Native { session: &session, issued: false };
    let result = model::execute(&mut native, &session.plan, address);
    let issued = native.issued;
    if issued {
        reservation.committed = true;
        SLOT.store(if result.is_ok() { AUTHENTICATED } else { QUARANTINED }, Ordering::Release);
        if result.is_ok() {
            *AUTHENTICATED_IMAGE.lock() = Some(pin);
            crate::println!("qcom-ipa: PAS15 ipa_fws authenticated");
        }
        // The metadata buffer stays charged and pinned: TrustZone keeps the address it was given.
        core::mem::forget(session);
    }
    result
}

/// Whether the pinned image was authenticated this boot (the IPA service's "may I touch registers" gate).
pub(crate) fn authenticated() -> bool {
    SLOT.load(Ordering::Acquire) == AUTHENTICATED
}

#[cfg(test)]
pub(super) fn test_admit_descriptor() {
    *DESCRIPTOR.lock() = Some(Descriptor { _private: () });
}
#[cfg(test)]
pub(super) fn test_slot() -> u8 {
    SLOT.load(Ordering::Acquire)
}
#[cfg(test)]
pub(super) fn test_reset_slot() {
    SLOT.store(FRESH, Ordering::Release);
    *AUTHENTICATED_IMAGE.lock() = None;
}
#[cfg(test)]
pub(super) fn test_pin() -> ImagePin {
    ImagePin { bytes: qcom_mdt::ipa_fws::IMAGE_BYTES as u64, sha256: qcom_mdt::ipa_fws::SHA256 }
}
