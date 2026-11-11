// SPDX-License-Identifier: GPL-2.0-only
//! Scoped cold-control mappings. Merely owning these does not authorize a
//! client to access UFS: powered authority follows acknowledged power votes.
use crate::{Block, Error, Registers, Result};
use dross_abi::vm;
use dross_rt::{bootstrap::Bootstrap, io, sys};

struct Window {
    memory: dross_rt::Handle,
    base: u64,
    offset: u32,
    bytes: u32,
}
pub struct NativeRegisters {
    windows: [Window; 5],
    writable: bool,
}
impl NativeRegisters {
    pub fn map(boot: &Bootstrap) -> Result<Self> {
        Self::map_access(boot, true)
    }
    /// Inventory derives READ-only Memory handles as well as READ-only page mappings.
    pub fn map_read_only(boot: &Bootstrap) -> Result<Self> {
        Self::map_access(boot, false)
    }
    fn map_access(boot: &Bootstrap, writable: bool) -> Result<Self> {
        fn map(
            boot: &Bootstrap,
            name: &str,
            physical: u64,
            offset: u32,
            bytes: u32,
            writable: bool,
        ) -> Result<Window> {
            if !writable {
                let suffix=name.strip_prefix("resource/").ok_or(Error::Mapping)?;
                let read_name=alloc::format!("hardware/{suffix}");
                if let Some(source)=boot.handle(&read_name) {
                    if sys::mem_size(source).map_err(|_|Error::Mapping)?!=bytes as u64{return Err(Error::Mapping);}
                    let memory=sys::dup(source,dross_abi::rights::READ|dross_abi::rights::MAP).map_err(|_|Error::Mapping)?;
                    let base=match sys::vm_map(memory,0,bytes as u64,0,vm::READ){Ok(base)=>base,Err(_)=>{let _=sys::close(memory);return Err(Error::Mapping);}};
                    return Ok(Window{memory,base,offset,bytes});
                }
            }
            let grant = boot.handle(name).ok_or(Error::Mapping)?;
            let (grant, owned) = if writable {
                (grant, false)
            } else {
                (
                    sys::dup(grant, dross_abi::rights::READ).map_err(|_| Error::Mapping)?,
                    true,
                )
            };
            let memory =
                sys::mem_physical(grant, physical, bytes as u64).map_err(|_| Error::Mapping);
            if owned {
                let _ = sys::close(grant);
            }
            let memory = memory?;
            let flags = vm::READ | if writable { vm::WRITE } else { 0 };
            let base = match sys::vm_map(memory, 0, bytes as u64, 0, flags) {
                Ok(base) => base,
                Err(_) => {
                    let _ = sys::close(memory);
                    return Err(Error::Mapping);
                }
            };
            Ok(Window {
                memory,
                base,
                offset,
                bytes,
            })
        }
        Ok(Self {
            writable,
            windows: [
                map(
                    boot,
                    "resource/qcom-gcc-52000",
                    0x00152000,
                    0x52000,
                    4096,
                    writable,
                )?,
                map(
                    boot,
                    "resource/qcom-gcc-77000",
                    0x00177000,
                    0x77000,
                    4096,
                    writable,
                )?,
                map(
                    boot,
                    "resource/qcom-gcc-82000",
                    0x00182000,
                    0x82000,
                    4096,
                    writable,
                )?,
                map(
                    boot,
                    "resource/qcom-gcc-8c000",
                    0x0018c000,
                    0x8c000,
                    4096,
                    writable,
                )?,
                map(boot, "resource/qcom-rsc", 0x179e0000, 0, 0x4000, writable)?,
            ],
        })
    }
    fn address(&self, block: Block, offset: u32) -> Result<u64> {
        if offset % 4 != 0 {
            return Err(Error::Mapping);
        }
        let windows = match block {
            Block::Gcc => &self.windows[..4],
            Block::Rsc => &self.windows[4..],
        };
        let window = windows
            .iter()
            .find(|window| {
                offset >= window.offset
                    && offset
                        .checked_add(4)
                        .is_some_and(|end| end <= window.offset + window.bytes)
            })
            .ok_or(Error::Mapping)?;
        Ok(window.base + (offset - window.offset) as u64)
    }
}
impl Registers for NativeRegisters {
    fn read(&self, block: Block, offset: u32) -> Result<u32> {
        let address = self.address(block, offset)?;
        io::device_fence();
        // SAFETY: address belongs to the aligned scoped mapping above.
        let value = unsafe { (address as *const u32).read_volatile() };
        io::device_fence();
        Ok(value)
    }
    fn write(&mut self, block: Block, offset: u32, value: u32) -> Result<()> {
        if !self.writable {
            return Err(Error::Mapping);
        }
        let address = self.address(block, offset)?;
        io::device_fence();
        // SAFETY: address belongs to the writable scoped mapping above.
        unsafe { (address as *mut u32).write_volatile(value) };
        io::device_fence();
        Ok(())
    }
    fn now_us(&self) -> u64 {
        sys::clock() / 1000
    }
    fn pause(&mut self) {
        sys::yield_now();
    }
}

/// Reads only the two aligned 32-bit SRAM pointer words. The returned numbers
/// are evidence, not authorization to map their target as RAM or device memory.
pub fn command_db_pointer(boot: &Bootstrap) -> Result<(u32, u32)> {
    let memory = boot.handle("qcom-cmd-db-pointer").ok_or(Error::Mapping)?;
    if boot.value_u64("qcom-cmd-db-pointer-offset") != Some(12) {
        return Err(Error::Mapping);
    }
    let size = sys::mem_size(memory).map_err(|_| Error::Mapping)?;
    if size != 4096 {
        return Err(Error::Mapping);
    }
    let mapped = sys::vm_map(memory, 0, size, 0, vm::READ).map_err(|_| Error::Mapping)?;
    io::device_fence();
    // SAFETY: both fixed aligned words are in the read-only SRAM page grant.
    let (base, length) = unsafe {
        (
            ((mapped + 12) as *const u32).read_volatile(),
            ((mapped + 16) as *const u32).read_volatile(),
        )
    };
    io::device_fence();
    let _ = sys::vm_unmap(mapped, size);
    Ok((base, length))
}

/// Read-only copy produced by the kernel after validating the runtime pointer
/// against this firmware's reserved ranges. This maps no firmware RAM itself.
pub struct CommandDbMapping {
    base: u64,
    mapped_bytes: u64,
    bytes: u64,
}
impl CommandDbMapping {
    pub fn map(boot: &Bootstrap) -> Result<Self> {
        let memory = boot.handle("hardware/qcom-cmd-db").ok_or(Error::Mapping)?;
        let mapped_bytes = sys::mem_size(memory).map_err(|_| Error::Mapping)?;
        let bytes = boot.value_u64("qcom-cmd-db-bytes").ok_or(Error::Mapping)?;
        if bytes < 144
            || bytes > 2 << 20
            || bytes % 4 != 0
            || bytes > mapped_bytes
            || mapped_bytes != bytes.next_multiple_of(4096)
        {
            return Err(Error::Mapping);
        }
        let base = sys::vm_map(memory, 0, mapped_bytes, 0, vm::READ).map_err(|_| Error::Mapping)?;
        Ok(Self {
            base,
            mapped_bytes,
            bytes,
        })
    }
    pub fn bytes(&self) -> &[u8] {
        // SAFETY: this object's read-only snapshot mapping spans these bytes.
        unsafe { core::slice::from_raw_parts(self.base as *const u8, self.bytes as usize) }
    }
}
impl Drop for CommandDbMapping {
    fn drop(&mut self) {
        let _ = sys::vm_unmap(self.base, self.mapped_bytes);
    }
}

/// Optional inherited standard-register snapshot. The cold grant is never renamed
/// or forwarded as powered authority; the returned values confer no DMA permission.
pub fn inherited_ufs_snapshot(boot: &Bootstrap, io: &NativeRegisters) -> Result<Option<[u32; 9]>> {
    let Some(grant) = boot.handle("resource/qcom-ufs-regs") else {
        return Ok(None);
    };
    crate::inventory::if_inherited_ufs_readable(io, || {
        // Strip WRITE before deriving the Memory handle, then map READ only.
        let read_grant = sys::dup(grant, dross_abi::rights::READ).map_err(|_| Error::Mapping)?;
        let memory = sys::mem_physical(read_grant, 0x01d84000, 4096).map_err(|_| Error::Mapping);
        let _ = sys::close(read_grant);
        let memory = memory?;
        let base = match sys::vm_map(memory, 0, 4096, 0, vm::READ) {
            Ok(base) => base,
            Err(_) => {
                let _ = sys::close(memory);
                return Err(Error::Mapping);
            }
        };
        let mut values = [0; 9];
        for (out, offset) in values.iter_mut().zip(crate::inventory::UFS_REGISTERS) {
            io::device_fence();
            // SAFETY: fixed aligned standard UFSHCI words in the read-only derived page.
            *out = unsafe { ((base + offset as u64) as *const u32).read_volatile() };
            io::device_fence();
        }
        let _ = sys::vm_unmap(base, 4096);
        let _ = sys::close(memory);
        Ok(values)
    })
}

impl Drop for Window {
    fn drop(&mut self) {
        let _ = sys::vm_unmap(self.base, self.bytes as u64);
        let _ = sys::close(self.memory);
    }
}
