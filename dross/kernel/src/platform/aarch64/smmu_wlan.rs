// SPDX-License-Identifier: GPL-2.0-only
//! Private Apps-SMMU bank for the WCN3990 copy engines (stream 0x40/1), the
//! "candidate_mutation_only_after_review" path of results/oneplus-6/
//! port-20261111/storage/smmu-namespace-next-policy.json: two equal complete
//! snapshots, a VMID no bank names, only a proven-free bank and SMR, a fresh
//! re-read before the first write, readback, the bank's own TLBIALL+SYNC after
//! its CBAR carries the new VMID, the SMR published last, and a final check that
//! only the chosen rows changed. Writes happen in smmu.rs `install`.
use super::{Binding, Group, Master, PAGE, Prepared, Table, apps_profile_owner, handoff_error, inventory, master_quiescent, model, stream_control};
use dross_abi::Error;
#[cfg(test)]
use crate::smmu_test_io as io;
#[cfg(not(test))]
use dross_abi::io;
struct ReadOnly(u64);
impl inventory::ReadRegisters for ReadOnly {
    fn read32(&mut self, offset: u64) -> Result<u32, inventory::Error> {
        if offset & 3 != 0 || offset >= 0x80000 {
            return Err(inventory::Error::Unsupported);
        }
        Ok(io::read32(self.0 + offset))
    }
}
pub(super) fn observe_twice(base: u64) -> Result<inventory::Snapshot, Error> {
    let mut reader = ReadOnly(base);
    // SAFETY: fixed FDT-admitted Apps 15000000+80000 with the installed UFS
    // domain's power, the caller's finite guard and the sole CONFIG lock held.
    let (first, second) = unsafe {
        inventory::observe(&mut reader).and_then(|first| inventory::observe(&mut reader).map(|second| (first, second)))
    }
    .map_err(handoff_error)?;
    if !same(&first, &second) {
        crate::println!("smmu: Wlan namespace changed between reads");
        return Err(Error::Busy);
    }
    Ok(first)
}
/// The private WLAN choice, from two equal complete snapshots: no valid SMR may
/// match stream 0x40/1; the lowest invalid SMR; the lowest bank with CBAR and
/// CBA2R zero, SCTLR.M clear, no stream referencing it and not the UFS bank; and
/// the lowest nonzero VMID that no bank's CBAR names. Reserves nothing in hardware.
pub(super) fn choose_wlan(s: &inventory::Snapshot, stream: u32, mask: u32, exclude: usize) -> Result<(usize, usize, u8), Error> {
    if s.streams.iter().any(|st| st.valid() && model::overlap(st.smr & 0xffff, (st.smr >> 16) & 0x7fff, stream, mask)) {
        return Err(Error::Busy);
    }
    let smr = s.streams.iter().position(|st| !st.valid()).ok_or(Error::NoResources)?;
    let mut referenced = [false; inventory::BANKS];
    for st in s.streams.iter().filter(|st| st.valid()) {
        if st.bank() < inventory::BANKS {
            referenced[st.bank()] = true;
        }
    }
    let bank = (0..inventory::BANKS)
        .find(|&b| {
            let k = s.banks[b];
            b != exclude && k.cbar == 0 && k.cba2r == 0 && k.sctlr & 1 == 0 && !referenced[b]
        })
        .ok_or(Error::NoResources)?;
    let vmid = (1..=255u8).find(|v| !s.banks.iter().any(|k| k.vmid() == *v)).ok_or(Error::NoResources)?;
    Ok((bank, smr, vmid))
}
/// The audio session has its own power and watchdog. Its private bank may
/// share the aperture only while the independently held UFS domain and power
/// lease still agree, the UFS master is stopped and the exact binding is live.
pub(super) fn verify_muted_peer(group: &Group, source: &super::MutedAdmission<'_>) -> Result<(), Error> {
    source.session.verify()?;
    if group.failed.load(core::sync::atomic::Ordering::Acquire) {
        return Err(Error::AccessDenied);
    }
    let peer = group.peer.as_ref().ok_or(Error::NotSupported)?;
    if group.master != Master::AdspAudio || peer.master != Master::Ufs {
        return Err(Error::AccessDenied);
    }
    source.power.verify()?;
    super::power_ready(group)?;
    master_quiescent(peer)?;
    if group.active.lock().is_some_and(|local| io::read32(local.cb + 0x58) & 0xc00001fe != 0) {
        return Err(Error::AccessDenied);
    }
    let binding = peer.active.lock().ok_or(Error::Busy)?;
    let receipt = peer.clean.lock();
    let clean = receipt.as_ref().ok_or(Error::AccessDenied)?;
    if clean.bank() != binding.bank || clean.stream() != binding.smr || binding.vmid != clean.vmid()
        || io::read32(binding.base) & inventory::FORBIDDEN_CONTROL != 0
        || io::read32(binding.base + 0x800 + binding.smr as u64 * 4) != clean.expected_smr()
        || io::read32(binding.base + 0xc00 + binding.smr as u64 * 4) != stream_control(Master::Ufs, binding.bank)
        || io::read32(binding.base + 0x1000 + binding.bank as u64 * 4) != clean.cbar()
        || io::read32(binding.base + 0x1800 + binding.bank as u64 * 4) != clean.cba2r()
        || io::read32(binding.cb) != super::handoff::SCTLR || io::read32(binding.cb + 0x58) & 0xc00001fe != 0
        || peer.failed.load(core::sync::atomic::Ordering::Acquire)
    {
        return Err(Error::AccessDenied);
    }
    Ok(())
}

pub(super) fn prepare_wlan(group: &Group, base: u64, geometry: model::Geometry, muted: Option<&super::MutedAdmission<'_>>) -> Result<Prepared, Error> {
    let peer = group.peer.as_ref().ok_or(Error::NotSupported)?;
    if let Some(session) = muted {
        verify_muted_peer(group, session)?;
    } else if group.master == Master::Usb {
        // A user-owned bank: the caller holds the USB lease and the controller
        // is halted; the Apps/UFS domain may belong to any process.
        master_quiescent(group)?;
    } else if group.master == Master::Wlan {
        // The Wi-Fi owner's bank, made once WLFW has WLAN in mission mode: WLAN's rails are on (only its
        // SecureFirmware grant's holder turns them on). Before binding no host CE ring exists, so stream 0x40 can't
        // address host memory; the Apps/UFS domain may belong to any process (ufsd).
        crate::board::qcom_wlan::wlan_ready()?;
    } else {
        // Same caller custody as the Apps/UFS handoff: the current process owns the UFS lease.
        apps_profile_owner(peer)?;
    }
    let ufs_bank = peer.active.lock().as_ref().map(|b| b.bank).ok_or(Error::Busy)?;
    let snapshot = observe_twice(base)?;
    let (bank, smr, vmid) = choose_wlan(&snapshot, group.scope.stream, group.scope.mask, ufs_bank).inspect_err(|e| {
        crate::println!("smmu: {:?} no free bank/SMR/VMID {e:?}", group.master);
    })?;
    let irq = model::context_irq(false, bank).ok_or(Error::NotSupported)?;
    let cb = base + geometry.context_offset + bank as u64 * PAGE;
    let fault = io::read32(cb + 0x58);
    if fault & 0xc00001fe != 0 {
        crate::println!("smmu: Wlan CB{bank} FSR={fault:08x} not clean");
        return Err(Error::Busy);
    }
    *group.snapshot.lock() = Some(snapshot);
    let root = Table::new(1, 0)?;
    crate::println!("smmu: {:?} SMR{smr} CB{bank} VMID{vmid} chosen; UFS CB{ufs_bank}", group.master);
    Ok((Binding { base, cb, bank, smr, asid: bank as u32 + 1, irq, vmid }, geometry, root, None))
}
pub(super) fn wlan_namespace_unchanged(group: &Group, base: u64) -> Result<(), Error> {
    let now = observe_twice(base)?;
    if !group.snapshot.lock().as_ref().is_some_and(|before| same(before, &now)) {
        crate::println!("smmu: Wlan namespace changed before configuration");
        return Err(Error::Busy);
    }
    Ok(())
}
/// Immediately before each publication write the new bank is the only bank
/// that may differ. Its SMR must remain invalid until the S2CR is verified.
pub(super) fn verify_muted_namespace(group: &Group, b: Binding, s2cr_written: bool) -> Result<(), Error> {
    let mut expected = group.snapshot.lock().clone().ok_or(Error::Busy)?;
    expected.banks[b.bank] = inventory::Bank {
        cbar: (1 << 16) | (15 << 12) | (3 << 8) | u32::from(b.vmid),
        cba2r: 1,
        sctlr: super::handoff::SCTLR,
    };
    if s2cr_written {
        expected.streams[b.smr].s2cr = stream_control(group.master, b.bank);
    }
    let observed = observe_twice(b.base)?;
    if !same(&expected, &observed) {
        return Err(Error::AccessDenied);
    }
    Ok(())
}

/// After publication, only the chosen SMR/S2CR and bank may differ from the
/// snapshot, and they must hold exactly what was written.
pub(super) fn wlan_only_own_rows_changed(group: &Group, b: Binding) -> Result<(), Error> {
    let after = observe_twice(b.base)?;
    let before = group.snapshot.lock().clone().ok_or(Error::Busy)?;
    let smr = 1 << 31 | (group.scope.mask << 16) | group.scope.stream;
    let ok = (after.control ^ before.control) & !CONTROL_VARIES == 0
        && (0..inventory::STREAMS).all(|i| {
            if i == b.smr {
                after.streams[i].smr == smr && after.streams[i].s2cr == stream_control(group.master, b.bank)
            } else {
                after.streams[i] == before.streams[i]
            }
        })
        && (0..inventory::BANKS).all(|i| {
            if i == b.bank {
                after.banks[i].cbar == (1 << 16) | (15 << 12) | (3 << 8) | u32::from(b.vmid)
                    && after.banks[i].cba2r == 1
                    && after.banks[i].enabled()
            } else {
                after.banks[i] == before.banks[i]
            }
        });
    if !ok {
        crate::println!("smmu: Wlan foreign namespace changed during configuration");
        return Err(Error::AccessDenied);
    }
    Ok(())
}
/// After CBAR/CBA2R: exact readback, then the bank's own S1 TLBIALL (all
/// entries tagged with its new VMID) and TLBSYNC, bounded to 100 ms.
pub(super) fn configured(b: Binding, cbar: u32) -> Result<(), Error> {
    let gr1 = b.base + PAGE;
    if io::read32(gr1 + 0x800 + b.bank as u64 * 4) != 1 || io::read32(gr1 + b.bank as u64 * 4) != cbar {
        crate::println!("smmu: Wlan CB{} CBAR/CBA2R readback refused", b.bank);
        return Err(Error::AccessDenied);
    }
    io::write32(b.cb + 0x618, 0);
    io::write32(b.cb + 0x7f0, 0);
    let start = crate::platform::ticks();
    let bound = (crate::time::tick_hz() / 10).max(1);
    while io::read32(b.cb + 0x7f4) & 1 != 0 {
        if crate::platform::ticks().wrapping_sub(start) >= bound {
            crate::println!("smmu: Wlan CB{} TLBIALL sync timed out", b.bank);
            return Err(Error::TimedOut);
        }
        core::hint::spin_loop();
    }
    Ok(())
}
/// sCR0 bit 18 was seen both set and clear across boots (002b0406, 002f0406);
/// every other word of the snapshot must match exactly.
const CONTROL_VARIES: u32 = 1 << 18;
pub(super) fn same(a: &inventory::Snapshot, b: &inventory::Snapshot) -> bool {
    (a.control ^ b.control) & !CONTROL_VARIES == 0 && a.streams == b.streams && a.banks == b.banks
}
