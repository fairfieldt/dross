// SPDX-License-Identifier: GPL-2.0-only
//! Exact reserved image writes, gated by the actual assignment ledger. Unwired.
use super::qcom_mss_assign::Assignments;
use qcom_mss::{
    self as mss,
    assign::{Kind, Owners},
};
pub(super) struct Staging {
    mba: u64,
    mpss: u64,
}
impl Staging {
    /// # Safety
    /// Both addresses are exact fixed paging_mss NC aliases, admitted from current
    /// no-map FDT reservations and excluded from WB aliases/allocation. Actual
    /// assignment/BootGuard/power custody outlives this object and all Q6 accesses.
    pub(super) unsafe fn new(mba: u64, mpss: u64) -> mss::Result<Self> {
        if mba != crate::paging::DEVICE_MAP + mss::MBA_BASE
            || mpss != crate::paging::DEVICE_MAP + mss::MPSS_BASE
        {
            return Err(mss::Error::Range);
        }
        Ok(Self { mba, mpss })
    }
    #[cfg(test)]
    pub(super) unsafe fn fixture(mba: *mut u8, mpss: *mut u8) -> Self {
        Self {
            mba: mba as u64,
            mpss: mpss as u64,
        }
    }
    pub(super) fn mba(&mut self, assign: &Assignments, bytes: &[u8]) -> mss::Result<()> {
        if assign.owners(Kind::Mba) != Owners::Hlos || bytes.is_empty() || bytes.len() > 1 << 20 {
            return Err(mss::Error::State);
        }
        // A source-expected HLOS mask alone can never authorize this write.
        let _receipt = assign.mba_write_receipt()?;
        // Normal-NC, not Device memory: ordinary bounded copy is permitted here.
        unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), self.mba as *mut u8, bytes.len()) }
        barrier();
        Ok(())
    }
    pub(super) fn segment(
        &mut self,
        assign: &Assignments,
        s: &qcom_mdt::Segment,
    ) -> mss::Result<()> {
        if assign.owners(Kind::Mpss) != Owners::Shared {
            return Err(mss::Error::State);
        }
        let offset = s
            .destination
            .checked_sub(mss::MPSS_BASE)
            .ok_or(mss::Error::Range)?;
        let end = offset
            .checked_add(s.memory_size)
            .ok_or(mss::Error::Overflow)?;
        if end > mss::MPSS_BYTES || s.memory_size < s.data.len() as u64 || s.memory_size == 0 {
            return Err(mss::Error::Range);
        }
        let dest = (self.mpss + offset) as *mut u8;
        unsafe {
            core::ptr::copy_nonoverlapping(s.data.as_ptr(), dest, s.data.len());
            core::ptr::write_bytes(
                dest.add(s.data.len()),
                0,
                s.memory_size as usize - s.data.len(),
            )
        }
        barrier();
        Ok(())
    }
}
fn barrier() {
    unsafe { core::arch::asm!("dsb sy", options(nostack, preserves_flags)) }
}
