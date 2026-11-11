// SPDX-License-Identifier: GPL-2.0-or-later
//! Native private-memory acceptance while AGX remains unstarted. No UAT/register writes.
use dross_abi::{Error, dma::private::GRANULE, rights, vm};
use dross_rt::{
    bootstrap::{self, Bootstrap, Builder},
    println, sys,
};

fn physical(base: u64, size: u64) -> Result<(), Error> {
    if base < 1 << 32
        || base % GRANULE != 0
        || base.checked_add(size).is_none_or(|end| end > 1 << 40)
    {
        return Err(Error::OutOfRange);
    }
    Ok(())
}

pub fn child(b: &Bootstrap) -> Result<(), Error> {
    let resource = b.handle("dma").ok_or(Error::NotFound)?;
    let (memory, base) = sys::dma_private_buffer_create(resource, GRANULE)?;
    physical(base, GRANULE)?;
    // Deliberately lose all userspace Memory references. Only the kernel's pin
    // should remain after this process exits. No hardware ever saw this address.
    sys::close(memory)?;
    println!("agx memory child: closed allocation at {base:#x} without reclamation");
    Ok(())
}

pub fn check(b: &Bootstrap) -> Result<(), Error> {
    if b.value_u64("chip") != Some(0x8112) {
        return Err(Error::NotSupported);
    }
    let resource = b.handle("dma").ok_or(Error::NotFound)?;
    let image = b.handle("self").ok_or(Error::NotFound)?;
    let maintenance = b.handle("translation-maintenance").ok_or(Error::NotFound)?;
    if sys::device_translation_invalidate(resource) != Err(Error::WrongType) {
        return Err(Error::AccessDenied);
    }
    sys::device_translation_invalidate(maintenance)?;
    println!("agx memory: dedicated translation maintenance passed; allocation authority alone denied");
    for size in [0, 4096, GRANULE + 1] {
        if sys::dma_private_buffer_create(resource, size) != Err(Error::InvalidArgs) {
            return Err(Error::InvalidArgs);
        }
    }
    for size in [GRANULE, 3 * GRANULE] {
        let (memory, base) = sys::dma_private_buffer_create(resource, size)?;
        physical(base, size)?;
        if sys::mem_size(memory)? != size {
            return Err(Error::InvalidArgs);
        }
        let at = sys::vm_map(memory, 0, size, 0, vm::READ | vm::WRITE)?;
        // SAFETY: exclusive CPU access to this complete fresh allocation. AGX is
        // unstarted, so there is no device alias or concurrent DMA publication.
        let bytes = unsafe { core::slice::from_raw_parts_mut(at as *mut u8, size as usize) };
        if bytes.iter().any(|&byte| byte != 0) {
            return Err(Error::InvalidArgs);
        }
        for (index, byte) in bytes.iter_mut().enumerate() {
            *byte = (index as u8).wrapping_mul(31);
        }
        if bytes
            .iter()
            .enumerate()
            .any(|(index, &byte)| byte != (index as u8).wrapping_mul(31))
        {
            return Err(Error::InvalidArgs);
        }
        sys::vm_unmap(at, size)?;
        sys::dma_private_buffer_reclaim(resource, memory)?;
        if sys::dma_private_buffer_reclaim(resource, memory) != Err(Error::NotFound) {
            return Err(Error::InvalidArgs);
        }
        sys::close(memory)?;
        println!(
            "agx memory: {size} private zeroed bytes above4GiB at {base:#x}, CPU pattern/reclaim passed"
        );
    }
    // No earlier owner is allowed in this pre-startup acceptance epoch.
    if sys::dma_private_domain_reclaim(resource)? != 0 {
        return Err(Error::Busy);
    }
    let process = bootstrap::spawn(
        image,
        "agx-memory-child",
        Builder::default()
            .value("mode", "memory-child")
            .handle("dma", sys::dup(resource, rights::ALL)?),
        u64::MAX,
    )?;
    if sys::process_wait(process, sys::after_ms(5000))? != 0 {
        return Err(Error::InvalidArgs);
    }
    sys::close(process)?;
    // The controller has never started. Whole-scope quiescence is established,
    // so the trusted parent can retire backing after loss of all owner handles.
    if sys::dma_private_domain_reclaim(resource)? != GRANULE {
        return Err(Error::InvalidArgs);
    }
    if sys::dma_private_domain_reclaim(resource)? != 0 {
        return Err(Error::InvalidArgs);
    }
    println!(
        "agx memory: child-exit pin and quiescent whole-scope reclaim passed; GPU remains unstarted"
    );
    Ok(())
}
