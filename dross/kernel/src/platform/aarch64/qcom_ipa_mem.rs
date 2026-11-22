// SPDX-License-Identifier: GPL-2.0-only
//! The IPA's two identity mappings, which its v3.5.1 memory contract needs (IPA_FIRMWARE = 164 exists; this is
//! IPA_MEMORY = 165). Linux `ipa_mem.c` does both in `ipa_mem_init`, IMEM first and SMEM second:
//!
//! * `ipa_imem_init(addr, size)`: a block of on-SoC IMEM the IPA reaches through the Apps SMMU with the AP's
//!   credentials. It is mapped at its own physical address, because the modem addresses the same memory directly.
//!   Here that is 0x146bd000 + 0x2000, the stock tree's `ipa_smmu_ap` `qcom,additional-mapping` and the same value
//!   mainline's ipa_mem.c is given.
//! * `ipa_smem_init(item, size)`: SMEM item 497 (host 1, the modem's APPS/modem partition), 8 KiB, mapped the same
//!   way: `iova = phys`. Linux allocates it when the bootloader left it out, and so does this: `qcom_mss_smem`
//!   allocates it under the SMEM hardware lock with its own epoch (`Purpose::IpaMemory`), which can reach no other
//!   item, and the published item is read back before it is used.
//!
//! Order, pinning and lifetime, which is what the hardware needs and what this module guarantees:
//! * Order: IMEM is mapped first, then SMEM, as `ipa_mem_init` orders them, and both before the service scripts any
//!   table memory. Nothing is mapped before the caller holds the IPA lease and owns the IPA domain.
//! * Noncached: the IMEM view is `Memory::device` (the kernel's device alias) and the SMEM view is
//!   `Memory::firmware_noncached_with` over the kernel's own Normal-NC SMEM alias, so neither has a cacheable
//!   alias for a stale line to come back through.
//! * Pinning and lifetime: both `Memory` objects are retained here for the rest of the boot, the SMMU tables keep
//!   the translations, and an Apps context is never disabled (DRIVER-RESTART.md), so the mappings outlive the
//!   process that asked and survive the service's restart. The SMEM allocation is never freed (SMEM has no free).
//! * The device addresses are the only thing reported. A RAM physical address is not handed to a driver as a
//!   capability: the call returns the two device addresses it mapped, for table registers and the modem handshake.
//! * Exactness and privacy: the item must be exactly 8192 uncached bytes and page aligned, so its translation is
//!   its own two pages and no neighbouring allocation is reachable through it. A new item is allocated with
//!   `padding_hdr`, which puts the payload on a page boundary (physical boot 17 measured a cold allocation landing
//!   at a granule offset and the strict driver refusing it, which is the condition padding removes). An item
//!   another writer left unaligned is refused rather than mapped: its pages would carry a neighbour's bytes, and
//!   nothing here remaps a neighbour to work around that. The address reported is the item's own address
//!   (Linux's `smem_iova` is the page base and is never read).
//! * Fail closed: both regions or none. A boot where item 497 cannot be found, allocated or validated gives the
//!   service an error and no identity mappings are recorded, so it cannot come up with IMEM alone and script table
//!   registers the modem cannot see.
use crate::{memory::Memory, process::Process};
use alloc::sync::Arc;
use dross_abi::{Error, dma};
use spin::Mutex;

/// The two mapped regions and the device addresses they were mapped at. The `Memory` objects are held only to
/// pin the mappings for the rest of the boot.
struct Identity {
    _imem: Arc<Memory>,
    _smem: Option<Arc<Memory>>,
    imem_at: u64,
    smem_at: u64,
}

/// Kept for the rest of the boot, like the mappings themselves and the SMEM allocation they describe. `Failed` is
/// sticky: a boot that could not map both regions never retries into a half-mapped domain.
enum State {
    Mapped(Identity),
    Failed,
}
static MAPPED: Mutex<Option<State>> = Mutex::new(None);
/// The kernel's one SMEM session, for the read-only item lookup.
static SMEM: Mutex<Option<super::qcom_mss_smem::Session>> = Mutex::new(None);

/// The IPA's IMEM region: (base, size), mapped at its base.
pub(super) const IMEM: (u64, u64) = (0x146b_d000, 0x2000);
/// SMEM item 497 (host 1) and the size `ipa_data-v3.5.1.c` gives it.
const SMEM_ITEM: u16 = 497;
const SMEM_BYTES: usize = 0x2000;
const SMEM_BASE: u64 = 0x8600_0000;

/// One word back: the IMEM device address in the low half, the SMEM device address in the high half (0 when the
/// item does not exist this boot). Both are the addresses the IPA and the modem use.
fn word(identity: &Identity) -> u64 {
    identity.imem_at | identity.smem_at << 32
}

/// The SMEM item: `(mapping base, mapping bytes, item address)`. Linux's `ipa_smem_init` finds or allocates item
/// 497 under the SMEM hardware lock and maps `addr & PAGE_MASK` for `PAGE_ALIGN(size + addr - phys)` bytes, and
/// that is exactly what these three numbers describe: the pages that contain the item, and the item's own address
/// for anything that has to name it.
fn smem_window() -> Result<(u64, u64, u64), Error> {
    let mut session = SMEM.lock();
    if session.is_none() {
        let resources = super::qcom_mss_power::resources().ok_or(Error::NotSupported)?;
        // SAFETY: the admitted no-map SMEM reservation; this is the kernel's only alias of it and the call is
        // idempotent with the modem service's.
        let base = unsafe {
            crate::paging::mss::map_mss(crate::paging::mss::MssRange::Smem, resources.reservations())
        }?;
        // SAFETY: the exact fixed alias just mapped.
        *session = Some(unsafe { super::qcom_mss_smem::Session::new(base) }.map_err(|_| Error::NotSupported)?);
    }
    let session = session.as_ref().ok_or(Error::NotSupported)?;
    // Discover first (read-only, under the hardware lock) and allocate only when the bootloader left it out, as
    // Linux's qcom_smem_alloc does. The allocation uses the IPA's own epoch, which reaches item 497 alone.
    let item = match session.find(SMEM_ITEM) {
        Ok(Some(item)) => item,
        Ok(None) => match session.allocate_ipa() {
            Ok(item) => {
                crate::println!("qcom-ipa: SMEM item {SMEM_ITEM} allocated, {} bytes", item.size);
                item
            }
            Err(error) => {
                crate::println!("qcom-ipa: SMEM item {SMEM_ITEM} allocation refused {error:?}");
                return Err(Error::Busy);
            }
        },
        Err(error) => {
            crate::println!("qcom-ipa: SMEM item {SMEM_ITEM} unreadable {error:?}");
            return Err(Error::Busy);
        }
    };
    if item.size != SMEM_BYTES || item.cached || item.offset & 7 != 0 {
        crate::println!(
            "qcom-ipa: SMEM item {SMEM_ITEM} is {} bytes cached={} offset={:#x}; the v3.5.1 item is {SMEM_BYTES} uncached bytes",
            item.size,
            item.cached,
            item.offset
        );
        return Err(Error::InvalidArgs);
    }
    let address = SMEM_BASE + item.offset as u64;
    if address & 4095 != 0 {
        crate::println!(
            "qcom-ipa: SMEM item {SMEM_ITEM} sits at SMEM offset {:#x}, not on a page boundary; its pages would carry another allocation",
            item.offset
        );
        return Err(Error::AccessDenied);
    }
    Ok((address, SMEM_BYTES as u64, address))
}

/// Map the IPA's identity regions in the caller's IPA domain, once per boot, and return the addresses.
pub(crate) fn map_identity(domain: &crate::iommu::Domain, process: &Arc<Process>) -> Result<u64, Error> {
    super::qcom_power::require_ipa_owner(process)?;
    if !domain.is_ipa() {
        crate::println!("qcom-ipa: identity mapping asked for a domain that is not the IPA's");
        return Err(Error::WrongType);
    }
    if !domain.held_by(process) {
        return Err(Error::AccessDenied);
    }
    let mut mapped = MAPPED.lock();
    match mapped.as_ref() {
        Some(State::Mapped(identity)) => return Ok(word(identity)),
        Some(State::Failed) => return Err(Error::Busy),
        None => {}
    }
    // Discover or allocate the SMEM item before any mapping, so a boot that cannot provide it fails without
    // leaving the domain half mapped. Then IMEM first and SMEM second, the order ipa_mem_init uses.
    let (smem_base, smem_bytes, smem_at) = match smem_window() {
        Ok(window) => window,
        Err(error) => {
            *mapped = Some(State::Failed);
            return Err(error);
        }
    };
    let imem = Arc::new(Memory::device(IMEM.0, IMEM.1));
    // SAFETY: inside the admitted no-map SMEM reservation and page aligned; the kernel's aliases of it are all
    // uncached, so no cacheable alias exists to go stale.
    let smem = match unsafe { Memory::firmware_noncached_with(smem_base, smem_bytes, true) } {
        Ok(memory) => Arc::new(memory),
        Err(error) => {
            crate::println!("qcom-ipa: SMEM view refused {error:?}");
            *mapped = Some(State::Failed);
            return Err(error);
        }
    };
    let result = domain
        .map_for(process, imem.clone(), 0, IMEM.1, IMEM.0, dma::READ | dma::WRITE)
        .and_then(|()| domain.map_for(process, smem.clone(), 0, smem_bytes, smem_base, dma::READ | dma::WRITE));
    if let Err(error) = result {
        crate::println!("qcom-ipa: identity mapping refused {error:?}; the IPA stays unmapped this boot");
        *mapped = Some(State::Failed);
        return Err(error);
    }
    let identity = Identity { _imem: imem, _smem: Some(smem), imem_at: IMEM.0, smem_at };
    let word = word(&identity);
    crate::println!(
        "qcom-ipa: identity IMEM {:#x}+{:#x} SMEM item {:#x} in {:#x}+{:#x}",
        IMEM.0,
        IMEM.1,
        smem_at,
        smem_base,
        smem_bytes
    );
    *mapped = Some(State::Mapped(identity));
    Ok(word)
}
